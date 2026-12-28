// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
    ops::Range,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, PoisonError},
};

use anyrender::{
    PaintScene,
    recording::{RenderCommand, Scene},
    render_to_buffer,
};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{
    Attribute, BaseDocument, CopyStyleGetters, DocumentConfig, Node, NodeId, QualName, local_name,
    ns, util::Color,
};
use blitz_html::HtmlDocument;
use blitz_traits::{
    net::{Bytes, NetHandler, NetProvider, Request, Url},
    shell::{ColorScheme, Viewport},
};

use super::{
    direction, dom, emphasis, fonts,
    frames::{self, Frames},
    generated,
    hyphens::{self, Wishes},
    initials,
    letters::{self, Letters},
    limits,
    math::{self, Formulas},
    package,
    pages::{self, Breaks, Page},
    ruby::{self, Reading},
    tables::{self, Tables},
    text::{Lines, Text},
    vertical::{self, Turn, Writer},
};
use crate::{Error, Image, Rect, image::MAX_PIXELS, xml};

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
///
/// Take from the default what you do not choose, so that new fields do not break your
/// program:
///
/// ```
/// use minji::{EpubLayout, EpubStyle, ReaderStyle};
///
/// let night = ReaderStyle {
///     paper: [18, 18, 18],
///     ink: [220, 220, 220],
///     ..ReaderStyle::default()
/// };
/// let layout = EpubLayout {
///     width: 600.0,
///     height: 900.0,
///     style: EpubStyle::Reader(night),
///     ..EpubLayout::default()
/// };
/// # assert_eq!(layout.scale, 1.0);
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct EpubLayout {
    /// The width of a page, with its margins.
    pub width: f32,
    /// How much is seen at once. Pictures are never higher.
    pub height: f32,
    /// The space at the left and at the right.
    pub margin: f32,
    /// Pixels of the image for each CSS pixel, as in screens of high density.
    pub scale: f32,
    /// Who chooses the look of the text.
    pub style: EpubStyle,
}

/// How the book says that a chapter is.
#[derive(Clone, Copy, Debug)]
pub(super) enum Design {
    /// The text goes on in as many pages as it needs.
    Free,
    /// One page, with its size if the chapter does not say it.
    Fixed(Option<(f32, f32)>),
}

/// Who chooses the look of the text.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum EpubStyle {
    /// The design of the book. Text without a size of its own has this one.
    Book {
        /// In CSS pixels.
        font_size: f32,
    },
    /// The same letter and colors in every book.
    Reader(ReaderStyle),
}

/// The letter and the colors that the reader prefers.
#[derive(Clone, Debug, PartialEq)]
pub struct ReaderStyle {
    /// The size of the letter, in CSS pixels.
    pub font_size: f32,
    /// Without serifs, the small strokes at the ends of the letters.
    pub sans_serif: bool,
    /// The height of each line, as times the size of the letter.
    pub line_height: f32,
    /// Extra space between letters, as times their size.
    pub letter_spacing: f32,
    /// Cuts words at the end of the lines, in the languages that Minji knows how to. Without
    /// it, only where the book asks for it.
    pub hyphens: bool,
    /// The space under each paragraph, as times the size of the letter. The first line then
    /// starts like the others. Without it, both are as in the book.
    pub paragraph_space: Option<f32>,
    /// The color behind the text: red, green and blue.
    pub paper: [u8; 3],
    /// The color of the text.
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
            hyphens: false,
            paragraph_space: None,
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
                values.extend(style.paragraph_space);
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
                if let Some(space) = style.paragraph_space {
                    let _ = write!(
                        css,
                        "p{{text-indent:0!important;margin:0 0 {space}em!important}}"
                    );
                }
            }
        }
        css
    }
}

/// Where a page with a fixed design is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fit {
    /// Times the size of the page.
    zoom: f32,
    /// The space at its left, in CSS pixels of the layout.
    left: f32,
}

/// A chapter ready to be drawn, in pages or as one long strip.
///
/// One with a fixed design is a single page, as large as it fits in the layout. It keeps
/// the look of the book whatever the style is.
///
/// It cannot go to another thread: open it in the one that draws it.
///
/// ```no_run
/// use minji::{Epub, EpubLayout, EpubMark};
///
/// let mut book = Epub::open("book.epub")?;
/// let mut chapter = book.chapter(0, &EpubLayout::default())?;
/// // The first place with these words, in yellow.
/// if let Some(range) = chapter.find("two words").into_iter().next() {
///     let page = chapter.text_page(range.start);
///     chapter.set_marks(&[EpubMark {
///         range,
///         paper: [255, 235, 120],
///         ink: [0, 0, 0],
///     }]);
///     chapter.draw_page(page)?;
/// }
/// # Ok::<(), minji::Error>(())
/// ```
pub struct EpubChapter {
    document: HtmlDocument,
    layout: EpubLayout,
    /// The size of the page if the design is fixed, in its own CSS pixels. The document
    /// is placed in them, and everything public is in those of the layout.
    page: Option<(f32, f32)>,
    /// The element with our own rules.
    style: NodeId,
    /// The rules for the first letters, which do not change.
    initials: String,
    wishes: Wishes,
    breaks: HashMap<NodeId, Breaks>,
    pages: Vec<Page>,
    text: Text,
    lines: Lines,
    readings: Vec<Reading>,
    /// Its text goes from top to bottom. The pages and the lines are turned, as
    /// [`Turn`] says, but what is public is not.
    is_vertical: bool,
    combined: HashSet<NodeId>,
    formulas: Formulas,
    frames: Frames,
    tables: Tables,
    letters: Letters,
    /// Text from the styles, which is not part of the book.
    added: Vec<NodeId>,
    /// The elements with letters to make bold, and where their lines start.
    bold: Vec<(NodeId, (f32, f32))>,
    /// Whether some letters have signs next to them.
    has_signs: bool,
    signs: Vec<emphasis::Placed>,
    /// With the place of each one.
    marks: Vec<(EpubMark, Vec<Rect>)>,
}

impl std::fmt::Debug for EpubChapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EpubChapter")
            .field("pages", &self.page_count())
            .finish_non_exhaustive()
    }
}

/// A part of the text with other colors, as when it is highlighted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpubMark {
    /// In bytes of [`EpubChapter::text`].
    pub range: Range<usize>,
    /// The color behind the text: red, green and blue.
    pub paper: [u8; 3],
    /// The color of the text.
    pub ink: [u8; 3],
}

/// A link of a chapter.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct EpubLink {
    /// As the book has it. [`Epub::link`](crate::Epub::link) says where it goes.
    pub reference: String,
    /// Usually one for each line.
    pub bounds: Vec<Rect>,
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
        design: Design,
        language: Option<&str>,
        layout: &EpubLayout,
        read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
    ) -> Result<Self, Error> {
        layout.check()?;
        guard(|| Self::load(path, bytes, design, language, layout, read))
    }

    fn load(
        path: &str,
        bytes: &[u8],
        design: Design,
        language: Option<&str>,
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
        limits::check_markup(&text)?;
        let requests = Arc::new(Requests::default());
        let config = DocumentConfig {
            base_url: Some(address.clone()),
            net_provider: Some(requests.clone()),
            viewport: Some(layout.viewport()),
            font_ctx: Some(fonts::context()),
            ..Default::default()
        };
        emphasis::enable();
        letters::enable();
        // Damaged books are read as browsers do with pages of the web.
        let is_xml = text.contains(XHTML) && xml::is_well_formed(&text);
        let mut document = if is_xml {
            HtmlDocument::from_xml(&text, config)
        } else {
            HtmlDocument::from_html(&text, config)
        };

        limits::check(&document)?;
        limits::empty_endless(&mut document);
        emphasis::rename_inside(&mut document);
        smooth_letters(&mut document);
        direction::decide(&mut document);
        let page = match design {
            Design::Free => None,
            Design::Fixed(_) if is_picture => limits::picture_size(bytes),
            // Without a size, the text can at least be read.
            Design::Fixed(size) => declared_size(&document).or(size),
        };
        let unused = alternate_styles(&document, &address);
        let style = add_style(&mut document)?;
        let mut styles = own_styles(&document);
        let mut budget = limits::Budget::new(&document);
        if !styles.iter().all(|style| budget.allows_sheet(style)) {
            return Err(Error::TooLarge);
        }
        let mut chapter = Self {
            document,
            layout: layout.clone(),
            page,
            style,
            initials: String::new(),
            wishes: Wishes::default(),
            breaks: HashMap::new(),
            pages: Vec::new(),
            text: Text::default(),
            lines: Lines::default(),
            readings: Vec::new(),
            is_vertical: false,
            combined: HashSet::new(),
            formulas: Formulas::default(),
            frames: Frames::default(),
            tables: Tables::default(),
            letters: Letters::default(),
            added: Vec::new(),
            bold: Vec::new(),
            has_signs: false,
            signs: Vec::new(),
            marks: Vec::new(),
        };
        let (mut files, mut size, mut pixels) = (0, 0, 0);
        let mut is_placed = false;
        let mut hyphens = HashMap::new();
        for _ in 0..MAX_ROUNDS {
            chapter.document.handle_messages();
            let mut waiting = requests.take();
            // Placing the text is the slowest part, so the style sheets go first.
            if waiting.is_empty() {
                if is_placed {
                    chapter.resolve();
                } else {
                    if styles.iter().any(|style| style.contains(":first-letter")) {
                        chapter.initials = initials::separate(&mut chapter.document, &styles);
                    }
                    chapter.is_vertical =
                        page.is_none() && vertical::is_wanted(&chapter.document, &styles);
                    if chapter.is_vertical {
                        chapter.combined = vertical::find_combined(&mut chapter.document, &styles);
                    }
                    chapter.apply_styles();
                    chapter.document.resolve_stylist(0.0);
                    let (added, has_new) = generated::write(&mut chapter.document, &styles);
                    let (letters, has_pieces) = Letters::prepare(&mut chapter.document);
                    chapter.letters = letters;
                    chapter.added = added;
                    if has_new || has_pieces {
                        chapter.document.resolve_stylist(0.0);
                    }
                    chapter.frames = Frames::prepare(&mut chapter.document);
                    chapter.has_signs = emphasis::prepare(&mut chapter.document);
                    chapter.tables = Tables::prepare(&mut chapter.document, chapter.is_vertical);
                    chapter.readings = ruby::prepare(&mut chapter.document, chapter.is_vertical);
                    if !chapter.is_vertical {
                        chapter.formulas = Formulas::prepare(&mut chapter.document);
                    }
                    chapter.wishes = Wishes::read(&chapter.document, &styles, language);
                    let by_default = chapter.wants_hyphens();
                    hyphens = hyphens::add(&mut chapter.document, &chapter.wishes, by_default);
                    chapter.breaks = pages::find_breaks(&chapter.document, &styles);
                    chapter.tables.join(&mut chapter.breaks);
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
                // Pictures also say what they accept.
                let accepts = request.headers.get("accept");
                let is_style =
                    accepts.is_some_and(|kinds| kinds.as_bytes().starts_with(b"text/css"));
                let content = if is_style && unused.contains(&request.url) {
                    None
                } else {
                    open(&address, &mut read)
                        .and_then(|bytes| limits::check_file(bytes, &mut pixels))
                };
                let sheet = content.as_ref().filter(|_| is_style);
                let sheet = sheet.map(|bytes| xml::decode(bytes));
                // The chapter can be read without it.
                let content = content.filter(|_| {
                    let sheet = sheet.as_ref();
                    sheet.is_none_or(|sheet| budget.allows_sheet(sheet))
                });
                match content {
                    Some(bytes) if files <= MAX_FILES && size + bytes.len() <= MAX_BYTES => {
                        size += bytes.len();
                        let bytes = if is_style {
                            emphasis::rename(bytes)
                        } else {
                            bytes
                        };
                        styles.extend(sheet);
                        handler.bytes(address, Bytes::from(bytes));
                    }
                    _ => handler.error(address, "not available".into()),
                }
            }
        }
        chapter.adjust(true);
        let mut ours = chapter.formulas.added.clone();
        ours.insert(chapter.style);
        ours.extend(&chapter.frames.added);
        ours.extend(&chapter.added);
        chapter.text = Text::read(&chapter.document, &ours, hyphens);
        chapter.cut()?;
        chapter.text.show(&chapter.lines);
        Ok(chapter)
    }

    /// Applies our rules and places everything.
    fn arrange(&mut self) {
        self.tables.make_no_space(&mut self.document);
        self.apply_styles();
        self.resolve();
    }

    /// Gives everything its place. After changing some elements, Blitz remembers the places of the
    /// others, but not that those next to a `float` depend on it.
    fn resolve(&mut self) {
        let is_floating = |node: &Node| {
            let style = node.primary_styles();
            style.is_some_and(|style| style.clone_float().is_floating())
        };
        if dom::elements(&self.document).any(is_floating) {
            let all: Vec<_> = dom::elements(&self.document).map(|node| node.id).collect();
            for element in all {
                if let Some(node) = self.document.get_node_mut(element) {
                    node.clear_layout_cache();
                }
            }
        }
        self.document.resolve_at_time_origin();
    }

    fn apply_styles(&mut self) {
        let own = match self.page {
            // Other readers do not leave the space of browsers around the page.
            Some(_) => ":where(body){margin:0}".to_owned(),
            None => self.layout.css(),
        };
        let turn = if self.is_vertical {
            // Its font can have other drawings for the signs.
            format!(
                "html{{height:{}px!important;min-height:0!important;max-height:none!important;\
                 max-width:none!important;margin:0!important;padding:0!important}}\
                 body{{height:100%!important;max-height:none!important;max-width:none!important;\
                 width:auto!important}}*{{writing-mode:vertical-rl!important}}\
                 *,html body a[href]{{\
                 font-feature-settings:\"vert\" 1!important;text-decoration:none!important}}\
                 img,svg{{max-width:{}px!important}}",
                self.layout.height,
                self.page_height(),
            )
        } else {
            // Vertical text inside of the other cannot be read as Blitz draws it.
            "*{writing-mode:horizontal-tb!important}".to_owned()
        };
        let css = format!(
            "{}\n{own}\n{turn}\n{}{}{}{}{}{}{}{}",
            self.initials,
            frames::CSS,
            emphasis::CSS,
            tables::CSS,
            generated::CSS,
            letters::CSS,
            direction::CSS,
            ruby::CSS,
            math::CSS
        );
        let viewport = self.viewport();
        self.document.set_viewport(viewport);
        let text = self.document.mutate().last_child_id(self.style);
        if let Some(text) = text {
            self.document.mutate().set_node_text(text, &css);
        }
        self.document.upsert_stylesheet_for_node(self.style);
    }

    /// Corrects what depends on the places that everything has. `are_new` says that the
    /// letters may have changed.
    fn adjust(&mut self, are_new: bool) {
        let mut has_changed = are_new && self.letters.fit(&mut self.document);
        if are_new && !self.formulas.is_empty() {
            self.formulas.place(&mut self.document);
            has_changed = true;
        }
        if has_changed {
            self.resolve();
        }
        if !self.formulas.is_empty() && self.formulas.fit(&mut self.document) {
            self.resolve();
        }
        if self.tables.make_space(&mut self.document) {
            self.resolve();
        }
    }

    /// The space before the first line of a page.
    fn edge(&self) -> f32 {
        if self.is_vertical {
            self.layout.margin
        } else {
            EDGE
        }
    }

    /// How much fits in a page, across its lines.
    fn page_height(&self) -> f32 {
        let side = if self.is_vertical {
            self.layout.width
        } else {
            self.layout.height
        };
        (side - 2.0 * self.edge()).max(1.0)
    }

    /// Whether the reader does.
    fn wants_hyphens(&self) -> bool {
        match &self.layout.style {
            EpubStyle::Book { .. } => false,
            EpubStyle::Reader(style) => style.hyphens && !self.is_fixed(),
        }
    }

    fn fit(&self) -> Fit {
        let Some((width, height)) = self.page else {
            return Fit {
                zoom: 1.0,
                left: 0.0,
            };
        };
        let zoom = (self.layout.width / width).min(self.layout.height / height);
        Fit {
            zoom,
            left: (self.layout.width - width * zoom) / 2.0,
        }
    }

    /// Pixels of the image for each CSS pixel of the document.
    fn scale(&self) -> f32 {
        self.layout.scale * self.fit().zoom
    }

    fn viewport(&self) -> Viewport {
        let Some((width, height)) = self.page else {
            return self.layout.viewport();
        };
        let scale = self.scale();
        let pixels = |side: f32| ((side * scale).round() as u32).max(1);
        Viewport::new(pixels(width), pixels(height), scale, ColorScheme::Light)
    }

    fn cut(&mut self) -> Result<(), Error> {
        limits::check_drawing(&self.document)?;
        self.lines = Lines::read(&self.document, &self.text, &self.readings, !self.is_fixed());
        if !self.is_vertical {
            self.frames.find(&self.document, self.lines.texts());
        }
        self.tables.find(&self.document, &mut self.lines);
        let has_bold = |element: NodeId| {
            let node = self.document.get_node(element);
            let element = node.and_then(|node| node.element_data());
            let text = element.and_then(|element| element.inline_layout_data.as_ref());
            text.is_some_and(|text| vertical::has_bold(text))
        };
        let texts = self.lines.texts().filter(|_| !self.is_vertical);
        self.bold = texts.filter(|(element, _)| has_bold(*element)).collect();
        if self.has_signs {
            let (combined, is_vertical) = (&self.combined, self.is_vertical);
            self.signs = emphasis::place(&self.document, self.lines.texts(), combined, is_vertical);
        }
        self.pages = if let Some((_, bottom)) = self.page {
            vec![Page { top: 0.0, bottom }]
        } else {
            let edge = self.edge();
            let height = self.page_height();
            let readings = self.lines.readings.iter();
            let readings = readings.map(|reading| (reading.start.1, reading.middle));
            pages::cut(
                &self.document,
                &self.breaks,
                readings,
                edge,
                height,
                edge.min(EDGE),
            )
        };
        for (mark, bounds) in &mut self.marks {
            let range = mark.range.clone();
            *bounds = self.lines.bounds(&self.document, &self.text, range);
        }
        Ok(())
    }

    /// Whether it is one page with a fixed design. The style of the layout does not change
    /// it.
    pub fn is_fixed(&self) -> bool {
        self.page.is_some()
    }

    /// Whether its text goes from top to bottom, with the lines from right to left. The
    /// strip is then its pages one under another.
    pub fn is_vertical(&self) -> bool {
        self.is_vertical
    }

    /// The page with a place of the document.
    fn page_with(&self, top: f32) -> usize {
        let next = self.pages.partition_point(|page| page.top <= top);
        next.saturating_sub(1)
    }

    /// Where the lines of a vertical page start.
    fn right(&self) -> f32 {
        self.layout.width - self.edge()
    }

    /// From the document to the strip.
    fn shown(&self, bounds: Rect) -> Rect {
        if self.is_vertical {
            let number = self.page_with(f32::midpoint(bounds.top, bounds.bottom));
            let above = number as f32 * self.layout.height;
            let right = self.right() + self.pages.get(number).map_or(0.0, |page| page.top);
            return Rect {
                left: right - bounds.bottom,
                top: above + bounds.left,
                right: right - bounds.top,
                bottom: above + bounds.right,
            };
        }
        let Fit { zoom, left } = self.fit();
        Rect {
            left: bounds.left * zoom + left,
            top: bounds.top * zoom,
            right: bounds.right * zoom + left,
            bottom: bounds.bottom * zoom,
        }
    }

    /// From the strip to the document.
    fn placed(&self, (x, y): (f32, f32)) -> (f32, f32) {
        if self.is_vertical {
            let number = self.page_at(y);
            let Some(page) = self.pages.get(number) else {
                return (0.0, 0.0);
            };
            let across = page.top + self.right() - x;
            // What is outside belongs to other pages.
            let across = across.clamp(page.top, (page.bottom - 1.0).max(page.top));
            return (y - number as f32 * self.layout.height, across);
        }
        let Fit { zoom, left } = self.fit();
        ((x - left) / zoom, y / zoom)
    }

    /// The layout that the chapter has now.
    pub fn layout(&self) -> &EpubLayout {
        &self.layout
    }

    /// Places the same chapter again, which takes much less than opening it.
    pub fn set_layout(&mut self, layout: &EpubLayout) -> Result<(), Error> {
        layout.check()?;
        let had_hyphens = self.wants_hyphens();
        let has_other_letters =
            self.layout.style != layout.style || self.layout.scale != layout.scale;
        self.layout = layout.clone();
        guard(|| {
            if self.wants_hyphens() != had_hyphens {
                self.text.remove_hyphens(&mut self.document);
                let by_default = self.wants_hyphens();
                let hyphens = hyphens::add(&mut self.document, &self.wishes, by_default);
                self.text.set_hyphens(hyphens);
            }
            self.arrange();
            self.adjust(has_other_letters);
            self.cut()
        })
    }

    /// The height of the whole strip, in CSS pixels.
    pub fn height(&self) -> f32 {
        if let Some((_, height)) = self.page {
            return height * self.fit().zoom;
        }
        if self.is_vertical {
            return self.pages.len() as f32 * self.layout.height;
        }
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
        let top = self.pages.get(page)?.top;
        Some(if self.is_vertical {
            page as f32 * self.layout.height
        } else {
            top
        })
    }

    /// The page with what is at a place of the strip.
    pub fn page_at(&self, top: f32) -> usize {
        if self.is_vertical {
            // Below zero it is zero.
            let page = (top / self.layout.height) as usize;
            return page.min(self.pages.len().saturating_sub(1));
        }
        self.page_with(top)
    }

    /// The place of the strip at the upper border of the image of a page. Adding it to a
    /// height in the page gives the same one in the strip.
    pub fn page_origin(&self, page: usize) -> Option<f32> {
        let top = self.page_top(page)?;
        Some(if self.is_fixed() {
            // It is in the middle.
            (self.height() - self.layout.height) / 2.0
        } else if self.is_vertical {
            top
        } else {
            top - EDGE
        })
    }

    /// All the text of the chapter as the file has it, also what is not seen. Places in
    /// it do not change with the layout.
    pub fn text(&self) -> &str {
        &self.text.raw
    }

    /// From bytes of [`text`](Self::text) to UTF-16 units, which is how browsers count.
    pub fn utf16_at(&self, at: usize) -> usize {
        self.text.utf16_at(at)
    }

    /// The opposite of [`utf16_at`](Self::utf16_at).
    pub fn byte_at(&self, at: usize) -> usize {
        self.text.byte_at(at)
    }

    /// Every place where `query` is, as ranges of [`text`](Self::text). It ignores
    /// capital letters, accents, line breaks and what is hidden.
    pub fn find(&self, query: &str) -> Vec<Range<usize>> {
        self.text.find(query)
    }

    /// A part of the text as it is read, with a line for each paragraph.
    pub fn copy(&self, range: Range<usize>) -> &str {
        self.text.copy(range)
    }

    /// The rectangles of the strip that cover a range of [`text`](Self::text): usually
    /// one for each line.
    pub fn bounds(&self, range: Range<usize>) -> Vec<Rect> {
        let bounds = self.lines.bounds(&self.document, &self.text, range);
        bounds.into_iter().map(|part| self.shown(part)).collect()
    }

    /// The word at a point of the strip, if there is one.
    pub fn word_at(&self, x: f32, y: f32) -> Option<Range<usize>> {
        let point = self.placed((x, y));
        self.lines.word_at(&self.document, &self.text, point)
    }

    /// The text between two points of the strip, as when dragging the pointer from one
    /// to the other. A point outside of the text uses the closest letter.
    pub fn select(&self, from: (f32, f32), to: (f32, f32)) -> Range<usize> {
        let at = |point| {
            let point = self.placed(point);
            self.lines.offset_at(&self.document, &self.text, point)
        };
        let (from, to) = (at(from), at(to));
        from.min(to)..from.max(to)
    }

    /// The first text under a place of the strip. It can be saved to come back later,
    /// even with another layout.
    pub fn text_at(&self, top: f32) -> Option<usize> {
        let top = if self.is_vertical {
            self.pages.get(self.page_at(top))?.top
        } else {
            self.placed((0.0, top)).1
        };
        self.lines.text_under(&self.document, &self.text, top)
    }

    /// Where a place of the text is in the strip.
    pub fn text_top(&self, at: usize) -> Option<f32> {
        let letter = self.lines.letter(&self.document, &self.text, at)?;
        Some(self.shown(letter).top)
    }

    /// The page with a place of the text.
    pub fn text_page(&self, at: usize) -> usize {
        let letter = self.lines.letter(&self.document, &self.text, at);
        letter.map_or(0, |letter| {
            self.page_with(f32::midpoint(letter.top, letter.bottom))
        })
    }

    /// Where the element with an `id` is in the strip, as in
    /// [`EpubPlace::part`](crate::EpubPlace::part).
    pub fn part_top(&self, part: &str) -> Option<f32> {
        let bounds = self.lines.name(&self.document, &self.text, part)?;
        Some(self.shown(bounds).top)
    }

    /// The links that are seen, in the order of the text.
    pub fn links(&self) -> Vec<EpubLink> {
        let links = self.lines.links(&self.document, &self.text);
        links
            .filter(|(_, bounds)| !bounds.is_empty())
            .map(|(reference, bounds)| EpubLink {
                reference: reference.to_owned(),
                bounds: bounds.into_iter().map(|part| self.shown(part)).collect(),
            })
            .collect()
    }

    /// Where the pictures are, in the order of the chapter. Those that are not seen are
    /// there without a place, so the number of each one does not change.
    pub fn pictures(&self) -> Vec<Option<Rect>> {
        let pictures = self.lines.pictures(&self.text);
        let shown = |place: Option<Rect>| place.map(|place| self.shown(place));
        pictures.into_iter().map(shown).collect()
    }

    /// Changes the parts of the text drawn with other colors. The last ones go over
    /// the others.
    pub fn set_marks(&mut self, marks: &[EpubMark]) {
        let place = |mark: &EpubMark| {
            let range = mark.range.clone();
            let bounds = self.lines.bounds(&self.document, &self.text, range);
            (mark.clone(), bounds)
        };
        self.marks = marks.iter().map(place).collect();
    }

    /// Draws a page, with the size of the layout.
    pub fn draw_page(&mut self, page: usize) -> Result<Image, Error> {
        let page = *self.pages.get(page).ok_or(Error::PageNotFound)?;
        let (width, height) = self.layout.viewport().window_size;
        if self.is_fixed() {
            let (_, own) = self.viewport().window_size;
            let above = i64::from(height.saturating_sub(own) / 2);
            return self.draw_fixed(-above, width, height);
        }
        if self.is_vertical {
            return self.draw_vertical(page, width, height);
        }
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
        if self.is_fixed() {
            return self.draw_fixed((top * scale).round() as i64, width, height);
        }
        if self.is_vertical {
            return self.draw_pages((top * scale).round() as i64, width, height);
        }
        let rgba = self.paint((top * scale).round(), width, height)?;
        Ok(Image::from_rgba(width, height, rgba))
    }

    fn draw_vertical(&mut self, page: Page, width: u32, height: u32) -> Result<Image, Error> {
        let scale = self.layout.scale;
        let mut rgba = self.paint((page.top * scale).round(), width, height)?;
        // The space around the page must not show the end of others.
        let paper = self.paint(-1e6, 1, 1)?;
        let right = ((self.right() * scale).round() as usize).min(width as usize);
        let size = ((page.bottom - page.top) * scale).ceil() as usize;
        let left = right.saturating_sub(size);
        for row in rgba.chunks_exact_mut(width as usize * 4) {
            let (inside, after) = row.split_at_mut(right * 4);
            for part in [&mut inside[..left * 4], after] {
                for pixel in part.as_chunks_mut::<4>().0 {
                    pixel.copy_from_slice(&paper);
                }
            }
        }
        Ok(Image::from_rgba(width, height, rgba))
    }

    /// The strip of a vertical chapter from `top`, in pixels.
    fn draw_pages(&mut self, top: i64, width: u32, height: u32) -> Result<Image, Error> {
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(Error::TooLarge);
        }
        let (_, own) = self.layout.viewport().window_size;
        let row = width as usize * 4;
        let paper = self.paint(-1e6, 1, 1)?;
        let mut rgba = paper.repeat(width as usize * height as usize);
        for (number, page) in self.pages.clone().into_iter().enumerate() {
            let start = number as i64 * i64::from(own) - top;
            if start >= i64::from(height) {
                break;
            }
            if start + i64::from(own) <= 0 {
                continue;
            }
            let image = self.draw_vertical(page, width, own)?;
            for (from, to) in image.rgba().chunks_exact(row).zip(start..) {
                if let Some(to) = usize::try_from(to).ok().filter(|&to| to < height as usize) {
                    rgba[to * row..(to + 1) * row].copy_from_slice(from);
                }
            }
        }
        Ok(Image::from_rgba(width, height, rgba))
    }

    /// The strip from `top` with a fixed page, and paper around it.
    fn draw_fixed(&mut self, top: i64, width: u32, height: u32) -> Result<Image, Error> {
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(Error::TooLarge);
        }
        let (own_width, own_height) = self.viewport().window_size;
        let page = self.paint(0.0, own_width, own_height)?;
        let [red, green, blue] = self.layout.paper();
        let mut rgba = [red, green, blue, 255].repeat(width as usize * height as usize);
        let left = (width.saturating_sub(own_width) / 2) as usize * 4;
        let row = own_width.min(width) as usize * 4;
        for (from, to) in page
            .chunks_exact(own_width as usize * 4)
            .zip(-top..)
            .filter_map(|(from, at)| Some((from, usize::try_from(at).ok()?)))
            .take_while(|&(_, at)| at < height as usize)
        {
            let start = to * width as usize * 4 + left;
            rgba[start..start + row].copy_from_slice(&from[..row]);
        }
        Ok(Image::from_rgba(width, height, rgba))
    }

    /// The document from `top`, with everything in pixels of the image.
    fn paint(&mut self, top: f32, width: u32, height: u32) -> Result<Vec<u8>, Error> {
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(Error::TooLarge);
        }
        let [red, green, blue] = if self.is_fixed() {
            [255; 3]
        } else {
            self.layout.paper()
        };
        let scale = self.scale();
        // From the places of the lines to the image, in pixels.
        let (view, scroll) = if let Some(right) = Turn::of(&self.document).right() {
            let start = self.right() * scale;
            let view = [0.0, 1.0, -1.0, 0.0, f64::from(start + top), 0.0];
            (kurbo::Affine::new(view), (right * scale - start - top, 0.0))
        } else {
            (kurbo::Affine::translate((0.0, -f64::from(top))), (0.0, top))
        };
        let view = View {
            place: view,
            top,
            width,
            height,
            paper: Color::from_rgb8(red, green, blue),
        };
        self.document.set_viewport_scroll(blitz_dom::Point {
            x: f64::from(scroll.0) / f64::from(scale),
            y: f64::from(scroll.1) / f64::from(scale),
        });
        let quick = guard(|| {
            let draw = |scene: &mut _| self.compose(scene, &view);
            Ok(render_to_buffer::<VelloCpuImageRenderer, _>(
                draw, width, height,
            ))
        });
        // One letter that cannot be drawn is enough to fail. It is rare, so they are only
        // looked at then.
        let mut rgba = quick.or_else(|_| {
            guard(|| {
                let mut scene = Scene::new();
                self.compose(&mut scene, &view);
                fonts::remove_damaged(&mut scene);
                let draw =
                    |all: &mut _| PaintScene::append_scene(all, scene, kurbo::Affine::IDENTITY);
                Ok(render_to_buffer::<VelloCpuImageRenderer, _>(
                    draw, width, height,
                ))
            })
        })?;
        let view = view.place;
        for (mark, bounds) in &self.marks {
            for bounds in bounds {
                let [left, top, right, bottom] =
                    [bounds.left, bounds.top, bounds.right, bounds.bottom]
                        .map(|side| f64::from(side * scale));
                let place = kurbo::Rect::new(left, top, right, bottom);
                paint_mark(&mut rgba, width, mark, view.transform_rect_bbox(place));
            }
        }
        Ok(rgba)
    }

    /// Draws everything but the marks.
    fn compose(&mut self, scene: &mut impl PaintScene, view: &View) {
        let &View {
            place,
            top,
            width,
            height,
            paper,
        } = view;
        let is_vertical = self.is_vertical;
        let page = kurbo::Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
        scene.fill(
            peniko::Fill::NonZero,
            kurbo::Affine::IDENTITY,
            paper,
            None,
            &page,
            anyrender::AntiAliasing::default(),
        );
        let document: &mut BaseDocument = &mut self.document;
        if is_vertical {
            // Blitz would draw the letters as if they were not turned.
            let mut boxes = Scene::new();
            blitz_paint::paint_scene(&mut boxes, document, 1.0, width, height, 0, 0);
            let is_text = |command: &_| matches!(command, RenderCommand::GlyphRun(_));
            boxes.commands.retain(|command| !is_text(command));
            scene.append_scene(boxes, kurbo::Affine::IDENTITY);
        } else {
            blitz_paint::paint_scene(scene, document, 1.0, width, height, 0, 0);
        }
        let lines = &self.lines;
        let bottom = top + if is_vertical { width } else { height } as f32;
        let shapes = self.tables.shapes().iter().chain(self.frames.shapes());
        frames::draw(shapes, scene, place, (top, bottom));
        for sign in self
            .signs
            .iter()
            .filter(|sign| sign.is_between(top, bottom))
        {
            sign.draw(scene, place);
        }
        let hyphens = lines.hyphens.iter();
        for hyphen in hyphens.filter(|hyphen| hyphen.is_between(top, bottom)) {
            hyphen.draw(scene, top);
        }
        let writer = Writer {
            document,
            combined: &self.combined,
            view: place,
            seen: (top, bottom),
            is_vertical,
            only_bold: false,
        };
        let find = |node| lines.place(node);
        let seen = (top, bottom);
        self.formulas.draw(scene, document, find, place, seen);
        let texts = lines.texts().filter(|_| is_vertical);
        let readings = lines.readings.iter();
        let readings = readings.map(|placed| (placed.node, placed.start));
        for (element, start) in texts.chain(readings) {
            writer.write(scene, element, start);
        }
        // Over the same letters, which Blitz has drawn.
        let writer = Writer {
            only_bold: true,
            ..writer
        };
        for &(element, start) in &self.bold {
            writer.write(scene, element, start);
        }
    }
}

/// What is drawn of a chapter, in pixels of the image.
struct View {
    /// From the places of the lines to the image.
    place: kurbo::Affine,
    top: f32,
    width: u32,
    height: u32,
    paper: Color,
}

/// Changes the colors of a rectangle of the image. The most common color there is the
/// paper, and the most different one the ink.
fn paint_mark(rgba: &mut [u8], width: u32, mark: &EpubMark, bounds: kurbo::Rect) {
    let width = width as usize;
    let pixels = rgba.as_chunks_mut::<4>().0;
    let height = pixels.len() / width.max(1);
    let place = |at: f64, limit: usize| (at.round().max(0.0) as usize).min(limit);
    let left = place(bounds.x0, width);
    let right = place(bounds.x1, width).max(left);
    let rows = place(bounds.y0, height)..place(bounds.y1, height);
    let mut counts: HashMap<[u8; 4], usize> = HashMap::new();
    for row in rows.clone() {
        for pixel in &pixels[row * width + left..row * width + right] {
            *counts.entry(*pixel).or_default() += 1;
        }
    }
    let common = counts.iter().max_by_key(|&(pixel, count)| (count, pixel));
    let Some((&paper, _)) = common else { return };
    let distance = |pixel: &[u8; 4]| -> u32 {
        let sides = pixel.iter().zip(&paper);
        sides.map(|(&a, &b)| u32::from(a.abs_diff(b))).sum()
    };
    let farthest = counts.keys().map(distance).max().unwrap_or(0).max(1);
    for row in rows {
        for pixel in &mut pixels[row * width + left..row * width + right] {
            let part = distance(pixel);
            for (side, (&paper, &ink)) in pixel.iter_mut().zip(mark.paper.iter().zip(&mark.ink)) {
                let mixed = u32::from(paper) * (farthest - part) + u32::from(ink) * part;
                *side = (mixed / farthest) as u8;
            }
        }
    }
}

/// Some drawings ask for text that is fast to draw. Browsers draw it as the rest, but
/// Blitz leaves its edges rough.
fn smooth_letters(document: &mut BaseDocument) {
    let name = QualName::new(None, ns!(), "text-rendering".into());
    let all = dom::elements(document).filter(|node| node.attr(name.local.clone()).is_some());
    let all: Vec<_> = all.map(|node| node.id).collect();
    for element in all {
        document.mutate().clear_attribute(element, name.clone());
    }
}

/// The size of the page that the chapter gives.
fn declared_size(document: &BaseDocument) -> Option<(f32, f32)> {
    let is_viewport = |name: &str| name.eq_ignore_ascii_case("viewport");
    dom::named(document, &["meta"]).iter().find_map(|&meta| {
        let meta = document.get_node(meta)?;
        meta.attr(local_name!("name"))
            .filter(|name| is_viewport(name))?;
        package::page_size(meta.attr(local_name!("content"))?)
    })
}

/// The style sheets written inside the chapter.
fn own_styles(document: &BaseDocument) -> Vec<String> {
    dom::named(document, &["style"])
        .iter()
        .filter_map(|&style| Some(document.get_node(style)?.text_content()))
        .collect()
}

/// Styles to choose from, such as one for the night. Blitz would use them all.
fn alternate_styles(document: &BaseDocument, address: &str) -> Vec<Url> {
    let Ok(address) = Url::parse(address) else {
        return Vec::new();
    };
    let is_alternate = |kind: &str| kind.eq_ignore_ascii_case("alternate");
    dom::named(document, &["link"])
        .iter()
        .filter_map(|&link| {
            let link = document.get_node(link)?.element_data()?;
            let mut kinds = link.attr(local_name!("rel"))?.split_whitespace();
            kinds.any(is_alternate).then_some(())?;
            address.join(link.attr(local_name!("href"))?).ok()
        })
        .collect()
}

/// Adds an empty style sheet at the end of the others.
fn add_style(document: &mut BaseDocument) -> Result<NodeId, Error> {
    let place = ["head", "body", "html"]
        .iter()
        .find_map(|name| dom::first_named(document, name))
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
