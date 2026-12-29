// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Every book here is made by the test itself.

use std::io::{Cursor, Write};

use minji::{
    Epub, EpubChapter, EpubLayout, EpubMark, EpubPlace, EpubStyle, EpubTarget, Error, Image,
    ReaderStyle, Rect,
};
use zip::{ZipWriter, write::SimpleFileOptions};

type Book = Epub<Cursor<Vec<u8>>>;

fn open(files: &[(&str, &[u8])]) -> Result<Book, Error> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in files {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    Epub::new(Cursor::new(zip.finish().unwrap().into_inner()))
}

const CONTAINER: (&str, &[u8]) = (
    "META-INF/container.xml",
    b"<container><rootfiles><rootfile full-path='OPS/book.opf'/></rootfiles></container>",
);
const PAGE: &[u8] = b"<html><body><p>Text</p></body></html>";

/// A picture of one color.
fn png(red: u8) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(2, 3, image::Rgb([red, 0, 0]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

/// A chapter and a part of it.
type Goes = Option<(usize, Option<String>)>;

fn place(chapter: usize, part: Option<&str>) -> Goes {
    Some((chapter, part.map(str::to_owned)))
}

fn headings(book: &Book) -> Vec<(&str, usize, Goes)> {
    let place = |place: &EpubPlace| (place.chapter, place.part.clone());
    book.contents()
        .iter()
        .map(|heading| {
            let place = heading.place.as_ref().map(place);
            (heading.title.as_str(), heading.level, place)
        })
        .collect()
}

#[test]
fn opens_an_epub_3() {
    let package = "<package version='3.0' unique-identifier='id'><metadata>
        <dc:title id='t1'>A subtitle</dc:title><dc:title id='t2'>The  &amp; title</dc:title>
        <meta refines='#t2' property='title-type'>main</meta>
        <dc:creator id='c1'>Ana</dc:creator><dc:creator id='c2'>Luis</dc:creator>
        <dc:creator id='c3'>Eva</dc:creator>
        <meta refines='#c2' property='role'>ill</meta>
        <meta refines='#c3' property='role'>aut</meta>
        <dc:language>es</dc:language></metadata>
        <manifest>
        <item id='n' href='nav.xhtml' properties='nav'/>
        <item id='a' href='text/one%201.xhtml'/><item id='b' href='Text/Two.xhtml'/>
        <item id='gone' href='gone.xhtml'/><item id='c' href='notes.xhtml'/>
        <item id='p' href='img/cover.png' properties='svg cover-image'/>
        </manifest>
        <spine page-progression-direction='rtl'><itemref idref='a'/><itemref idref='gone'/>
        <itemref idref='nothing'/><itemref idref='b'/><itemref idref='c' linear='no'/></spine>
        </package>";
    let navigation = "<html><body><nav epub:type='landmarks'><ol><li><a href='x'>No</a></li></ol>
        </nav><nav epub:type='toc'><h1>Contents</h1><ol>
        <li><a href='text/one%201.xhtml'>One&nbsp;<i>1</i></a><ol>
          <li><a href='text/two.xhtml#s%31'>Inside</a></li></ol></li>
        <li><span>Only a title</span><ol><li><a href='gone.xhtml'>Gone</a></li></ol></li>
        <li><a href='notes.xhtml'><img src='x' alt='A picture'/></a></li>
        </ol></nav></body></html>";
    let mut book = open(&[
        ("mimetype", b"application/epub+zip"),
        CONTAINER,
        ("OPS/book.opf", package.as_bytes()),
        ("OPS/nav.xhtml", navigation.as_bytes()),
        ("OPS/text/one 1.xhtml", PAGE),
        ("OPS/text/two.xhtml", PAGE),
        ("OPS/notes.xhtml", PAGE),
        ("OPS/img/cover.png", &png(9)),
    ])
    .unwrap();
    let info = book.info();
    assert_eq!(info.title.as_deref(), Some("The & title"));
    assert_eq!(info.author.as_deref(), Some("Ana, Eva"));
    assert_eq!(info.language.as_deref(), Some("es"));
    assert!(info.right_to_left && !info.fixed_layout);

    assert_eq!(book.chapter_count(), 3);
    assert_eq!(book.chapter_name(1), Some("OPS/Text/Two.xhtml"));
    assert_eq!(book.chapter_name(3), None);
    let main: Vec<_> = (0..4).map(|at| book.is_main_chapter(at)).collect();
    assert_eq!(main, [true, true, false, false]);
    assert_eq!(
        headings(&book),
        [
            ("One 1", 0, place(0, None)),
            ("Inside", 1, place(1, Some("s1"))),
            ("Only a title", 0, None),
            ("Gone", 1, None),
            ("A picture", 0, place(2, None)),
        ]
    );
    let cover = book.cover().unwrap().unwrap();
    assert_eq!((cover.width(), cover.height()), (2, 3));

    let link = |chapter, reference| match book.link(chapter, reference) {
        Some(EpubTarget::Place(place)) => format!("{} {:?}", place.chapter, place.part),
        Some(EpubTarget::Address(address)) => address,
        _ => "nothing".to_owned(),
    };
    assert_eq!(link(0, "two.xhtml#x"), "1 Some(\"x\")");
    assert_eq!(link(2, "#x"), "2 Some(\"x\")");
    assert_eq!(link(2, "https://example.com/a"), "https://example.com/a");
    for other in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "img/cover.png",
        "../../x",
    ] {
        assert_eq!(link(2, other), "nothing");
    }
    assert_eq!(link(9, "#x"), "nothing");
}

#[test]
fn opens_an_epub_2() {
    let package = b"<opf:package xmlns:opf='x'><opf:metadata><dc-metadata>
        <dc:title>Old</dc:title><dc:creator opf:role='trl'>Translator</dc:creator>
        </dc-metadata><opf:meta name='cover' content='pic'/></opf:metadata><opf:manifest>
        <opf:item id='pic' href='c.png'/><opf:item id='a' href='a.html'/>
        <opf:item id='toc' href='toc.ncx' media-type='application/x-dtbncx+xml'/>
        </opf:manifest><opf:spine toc='toc'><opf:itemref idref='a'/></opf:spine></opf:package>";
    let ncx = b"<ncx><navMap><navPoint><navLabel><text>Part</text></navLabel>
        <content src='a.html'/><navPoint><navLabel><text>Chapter</text></navLabel>
        <content src='a.html#c'/></navPoint></navPoint></navMap></ncx>";
    let mut book = open(&[
        // Without the file that says where the package is.
        ("content.opf", package),
        ("toc.ncx", ncx),
        ("a.html", PAGE),
        ("c.png", &png(1)),
    ])
    .unwrap();
    assert_eq!(book.info().title.as_deref(), Some("Old"));
    // Better than nobody.
    assert_eq!(book.info().author.as_deref(), Some("Translator"));
    assert_eq!(
        headings(&book),
        [
            ("Part", 0, place(0, None)),
            ("Chapter", 1, place(0, Some("c")))
        ]
    );
    assert_eq!(book.cover().unwrap().unwrap().width(), 2);
}

/// A book with one chapter, and the cover that `cover` declares.
fn with_cover(metadata: &str, chapter: &[u8], guide: &str) -> Book {
    let package = format!(
        "<package><metadata>{metadata}</metadata><manifest><item id='a' href='a.xhtml'/>
         </manifest><spine><itemref idref='a'/></spine>{guide}</package>"
    );
    open(&[
        CONTAINER,
        ("OPS/book.opf", package.as_bytes()),
        ("OPS/a.xhtml", chapter),
        (
            "OPS/c.xhtml",
            b"<html><head><title>Cover</title></head><body><svg>\
            <image xlink:href='c.png'/></svg></body></html>",
        ),
        ("OPS/c.png", &png(1)),
        ("OPS/broken.png", b"no"),
    ])
    .unwrap()
}

#[test]
fn finds_the_cover_in_other_places() {
    let found = |mut book: Book| book.cover().unwrap().is_some();
    let guide = "<guide><reference type='cover' href='c.xhtml'/></guide>";
    let broken = "<meta name='cover' content='broken.png'/>";
    assert!(found(with_cover("", PAGE, guide)));
    assert!(found(with_cover(broken, PAGE, guide)));
    assert!(found(with_cover(
        "<meta name='cover' content='c.png'/>",
        PAGE,
        ""
    )));
    let only_picture = b"<html><body><div><img src='c.png'/></div></body></html>";
    assert!(found(with_cover("", only_picture, "")));
    assert!(!found(with_cover("", PAGE, "")));
    let with_text = b"<html><body><img src='c.png'/>Text</body></html>";
    assert!(!found(with_cover("", with_text, "")));
    assert!(with_cover(broken, PAGE, "").cover().is_err());
}

#[test]
fn rejects_what_it_cannot_read() {
    let package: &[u8] = b"<package><manifest><item id='a' href='a.xhtml'/></manifest>
        <spine><itemref idref='a'/></spine></package>";
    let locked = |algorithm: &str, file: &str| {
        let encryption = format!(
            "<encryption><enc:EncryptedData><enc:EncryptionMethod Algorithm='{algorithm}'/>
             <enc:CipherData><enc:CipherReference URI='{file}'/></enc:CipherData>
             </enc:EncryptedData></encryption>"
        );
        open(&[
            CONTAINER,
            ("OPS/book.opf", package),
            ("OPS/a.xhtml", PAGE),
            ("META-INF/encryption.xml", encryption.as_bytes()),
        ])
    };
    let drm = "http://www.w3.org/2001/04/xmlenc#aes128-cbc";
    assert!(matches!(locked(drm, "OPS/a.xhtml"), Err(Error::Encrypted)));
    // Hidden fonts are not DRM.
    let font = "http://www.idpf.org/2008/embedding";
    assert!(locked(font, "OPS/font.otf").is_ok());

    let missing = open(&[CONTAINER, ("OPS/book.opf", package)]);
    assert!(matches!(missing, Err(Error::NoPages)));
    assert!(matches!(open(&[("a.txt", b"x")]), Err(Error::Damaged(_))));
    assert!(Epub::new(Cursor::new(b"PK\x03\x04".to_vec())).is_err());
}

/// A book with one chapter and other files, and a layout of 200 by 100 without margin.
fn with_chapter(chapter: &str, files: &[(&str, &[u8])]) -> (Book, EpubLayout) {
    with_design("", "", chapter, files)
}

/// The same with more metadata, and what its place in the order says.
fn with_design(
    metadata: &str,
    properties: &str,
    chapter: &str,
    files: &[(&str, &[u8])],
) -> (Book, EpubLayout) {
    let package = format!(
        "<package version='3.0'><metadata>{metadata}</metadata><manifest>
        <item id='a' href='text/a.xhtml'/></manifest>
        <spine><itemref idref='a' properties='{properties}'/></spine></package>"
    );
    let mut all = vec![
        CONTAINER,
        ("OPS/book.opf", package.as_bytes()),
        ("OPS/text/a.xhtml", chapter.as_bytes()),
    ];
    all.extend(files);
    let layout = EpubLayout {
        width: 200.0,
        height: 100.0,
        margin: 0.0,
        scale: 1.0,
        style: EpubStyle::Book { font_size: 16.0 },
    };
    (open(&all).unwrap(), layout)
}

fn pixel(image: &Image, x: u32, y: u32) -> [u8; 3] {
    let at = (y * image.width() + x) as usize * 4;
    image.rgba()[at..at + 3].try_into().unwrap()
}

const WHITE: [u8; 3] = [255; 3];
const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

#[test]
fn draws_a_chapter_with_the_files_of_the_book() {
    let chapter = "<html xmlns='http://www.w3.org/1999/xhtml'><head>
        <link rel='stylesheet' href='../css/one%201.css'/>
        <link rel='alternate stylesheet' href='../css/night.css'/></head><body>
        <div class='a'/><img src='../img/red.png'/><div class='b'/></body></html>";
    let (mut book, mut layout) = with_chapter(
        chapter,
        &[
            (
                "OPS/css/one 1.css",
                b"@import 'two.css'; .a{height:20px;background:blue}",
            ),
            (
                "OPS/css/two.css",
                b"img{display:block;width:40px;height:30px} .b{height:300px}",
            ),
            ("OPS/css/night.css", b"body{background:black}"),
            ("OPS/img/red.png", &png(255)),
        ],
    );
    let mut chapter = book.chapter(0, &layout).unwrap();
    assert_eq!(chapter.height(), 18.0 + 20.0 + 30.0 + 300.0 + 18.0);
    let image = chapter.draw(0.0, 100.0).unwrap();
    assert_eq!((image.width(), image.height()), (200, 100));
    assert_eq!(pixel(&image, 5, 5), WHITE);
    assert_eq!(pixel(&image, 5, 25), BLUE);
    assert_eq!(pixel(&image, 20, 50), RED);
    assert_eq!(pixel(&image, 60, 50), WHITE);

    // Further down, and in a screen of high density.
    assert_eq!(pixel(&chapter.draw(20.0, 100.0).unwrap(), 5, 10), BLUE);
    layout.scale = 2.0;
    chapter.set_layout(&layout).unwrap();
    let image = chapter.draw(20.0, 100.0).unwrap();
    assert_eq!((image.width(), image.height()), (400, 200));
    assert_eq!(pixel(&image, 10, 20), BLUE);
    assert_eq!(pixel(&image, 40, 60), RED);
}

#[test]
fn only_reads_files_of_the_book() {
    let outside = std::env::temp_dir().join(format!("minji-{}.png", std::process::id()));
    std::fs::write(&outside, png(255)).unwrap();
    let path = outside.to_str().unwrap().replace('\\', "/");
    let chapter = format!(
        "<html><body><style>img{{display:block;width:200px;height:30px}}</style>
        <img src='file:///{}'/><img src='../../../../../../..{path}'/></body></html>",
        path.trim_start_matches('/'),
    );
    let (mut book, layout) = with_chapter(&chapter, &[]);
    let image = book.chapter(0, &layout).unwrap().draw(0.0, 100.0).unwrap();
    std::fs::remove_file(&outside).unwrap();
    assert!(image.rgba().iter().all(|&value| value == 255));
}

#[test]
fn uses_the_style_of_the_reader() {
    let chapter = "<html><body style='background:red'><p>Some words</p></body></html>";
    let (mut book, mut layout) = with_chapter(chapter, &[]);
    let mut chapter = book.chapter(0, &layout).unwrap();
    assert_eq!(pixel(&chapter.draw(0.0, 100.0).unwrap(), 199, 99), RED);
    let small = chapter.height();

    layout.style = EpubStyle::Reader(ReaderStyle {
        font_size: 40.0,
        paper: [10, 20, 30],
        ..ReaderStyle::default()
    });
    chapter.set_layout(&layout).unwrap();
    assert_eq!(
        pixel(&chapter.draw(0.0, 100.0).unwrap(), 199, 99),
        [10, 20, 30]
    );
    assert!(chapter.height() > small);

    for (width, margin, scale) in [
        (0.0, 0.0, 1.0),
        (f32::NAN, 0.0, 1.0),
        (200.0, 100.0, 1.0),
        (200.0, -1.0, 1.0),
        (200.0, 0.0, 1e9),
    ] {
        let wrong = EpubLayout {
            width,
            margin,
            scale,
            ..layout.clone()
        };
        assert!(matches!(
            chapter.set_layout(&wrong),
            Err(Error::InvalidLayout)
        ));
    }
    assert!(matches!(book.chapter(1, &layout), Err(Error::PageNotFound)));
}

#[test]
fn draws_large_initials() {
    let chapter = "<html><head><style>p{margin:0}
        p.first::first-letter{float:left;width:50px;height:60px;background:blue}</style></head>
        <body><p class='first'>Once</p><p>Other</p></body></html>";
    let (mut book, layout) = with_chapter(chapter, &[]);
    let image = book.chapter(0, &layout).unwrap().draw(0.0, 100.0).unwrap();
    assert_eq!(pixel(&image, 48, 75), BLUE);
    assert_eq!(pixel(&image, 48, 80), WHITE);

    // Its line can be lower than those of the text, and then it does not push them.
    let chapter = "<html><head><style>
        p.first::first-letter{float:left;font-size:60px;line-height:0.1}</style></head>
        <body><p class='first'>Once</p><p>Other</p></body></html>";
    let (mut book, mut layout) = with_chapter(chapter, &[]);
    layout.style = EpubStyle::Reader(ReaderStyle {
        paragraph_space: Some(0.5),
        ..ReaderStyle::default()
    });
    let chapter = book.chapter(0, &layout).unwrap();
    let other = chapter.bounds(chapter.find("ther")[0].clone())[0];
    let once = chapter.bounds(chapter.find("nce")[0].clone())[0];
    assert!(other.left < once.left, "{once:?} {other:?}");
}

#[test]
fn puts_the_same_space_between_paragraphs() {
    let chapter = "<html><head><style>p{margin:70px 0;text-indent:50px}</style></head>
        <body><p id='a'>One</p><p id='b'>Two</p></body></html>";
    let (mut book, mut layout) = with_chapter(chapter, &[]);
    let mut places = |space| {
        layout.style = EpubStyle::Reader(ReaderStyle {
            font_size: 20.0,
            line_height: 1.5,
            paragraph_space: space,
            ..ReaderStyle::default()
        });
        let chapter = book.chapter(0, &layout).unwrap();
        let top = |part| chapter.part_top(part).unwrap();
        let left = chapter.bounds(chapter.find("Two")[0].clone())[0].left;
        (top("b") - top("a"), left)
    };
    let (own, indented) = places(None);
    let (same, left) = places(Some(0.5));
    assert_eq!((own, same), (100.0, 40.0));
    assert_eq!(indented - left, 50.0);
}

#[test]
fn accepts_damaged_chapters() {
    for chapter in [
        "",
        "Only text",
        "<html><head></html>",
        "<p>Not <b>closed &nbsp; &nothing; <img src=x>",
        "<html><body><img src='data:image/png;base64,AAAA'/><style>@import 'a.xhtml'; p{",
        "<html><body><iframe src='a.xhtml'/><object data='a.xhtml'/></body></html>",
    ] {
        let (mut book, layout) = with_chapter(chapter, &[]);
        book.chapter(0, &layout).unwrap().draw(0.0, 100.0).unwrap();
    }
}

const GREEN: [u8; 3] = [0, 128, 0];

/// The color in the middle of the first row of each page, and of its last one.
fn page_colors(chapter: &mut EpubChapter) -> Vec<([u8; 3], [u8; 3])> {
    let scale = chapter.layout().scale;
    (0..chapter.page_count())
        .map(|page| {
            let image = chapter.draw_page(page).unwrap();
            let row = |y: f32| pixel(&image, 10, (y * scale) as u32);
            assert_eq!((row(17.0), row(82.0)), (WHITE, WHITE));
            (row(19.0), row(81.0))
        })
        .collect()
}

#[test]
fn cuts_a_chapter_in_pages() {
    // In each page there are 64 pixels for the content.
    let chapter = "<html><head><style>div,hr{margin:0;border:0;height:40px;background:red}
        .b{background:blue} .g{background:green}
        .new{page-break-before:always} .end{height:10px;break-after:page}
        @media print{div{page-break-before:always}}</style></head>
        <body><div/><hr/><hr class='b'/><hr class='g new' style='height:20px'/><hr class='end'/>
        <hr class='b' style='height:20px;break-after:avoid'/><hr style='height:20px'/>
        </body></html>";
    let chapter = chapter.replace("<div/>", "");
    let (mut book, mut layout) = with_chapter(&chapter, &[]);
    let mut chapter = book.chapter(0, &layout).unwrap();
    for scale in [1.0, 2.0] {
        layout.scale = scale;
        chapter.set_layout(&layout).unwrap();
        assert_eq!(
            page_colors(&mut chapter),
            [(RED, WHITE), (BLUE, WHITE), (GREEN, WHITE), (BLUE, WHITE)]
        );
        assert_eq!(chapter.page_top(1), Some(58.0));
        assert_eq!((chapter.page_at(0.0), chapter.page_at(57.0)), (0, 0));
        assert_eq!((chapter.page_at(58.0), chapter.page_at(1e9)), (1, 3));
    }
    assert!(matches!(chapter.draw_page(4), Err(Error::PageNotFound)));

    // With more space there are only the pages that the book asks for.
    layout.height = 1000.0;
    chapter.set_layout(&layout).unwrap();
    assert_eq!(chapter.page_count(), 3);
}

#[test]
fn does_not_break_lines_nor_pictures() {
    let words = "Some words that need many lines. ".repeat(30);
    let chapter = format!(
        "<html><body><p>{words}</p><img src='../img/red.png' style='width:200px;height:500px'/>
        <h2>A title</h2><p>{words}</p></body></html>"
    );
    let (mut book, mut layout) = with_chapter(&chapter, &[("OPS/img/red.png", &png(255))]);
    layout.height = 300.0;
    let mut chapter = book.chapter(0, &layout).unwrap();
    assert!(chapter.page_count() > 5);
    let mut ink = [0, 0];
    let mut has_picture = 0;
    for page in 0..chapter.page_count() {
        let image = chapter.draw_page(page).unwrap();
        ink[0] += image.rgba().iter().filter(|&&value| value < 100).count();
        has_picture += usize::from(image.rgba().chunks(4).any(|pixel| pixel[..3] == RED));
    }
    let mut top = 0.0;
    while top < chapter.height() {
        let image = chapter.draw(top, 100.0).unwrap();
        ink[1] += image.rgba().iter().filter(|&&value| value < 100).count();
        top += 100.0;
    }
    // Everything is once in the pages, and the picture in only one.
    assert_eq!(ink[0], ink[1]);
    assert_eq!(has_picture, 1);
}

#[test]
fn keeps_the_places_of_the_text() {
    let chapter = "<html><head><title>No</title><style>.no{display:none}</style></head><body>
<h1>A\u{a0}title</h1><p class='no'>Hidden word</p>
<p>Caf\u{e9} \u{1f600} <b>bo</b>ld   and
long.</p><p>Extra\u{ad}ordinary</p></body></html>";
    let (mut book, mut layout) = with_chapter(chapter, &[]);
    let mut chapter = book.chapter(0, &layout).unwrap();
    // As a browser has it: with the hidden text, the lines and the spaces.
    let text =
        "\nA\u{a0}titleHidden word\nCaf\u{e9} \u{1f600} bold   and\nlong.Extra\u{ad}ordinary";
    assert_eq!(chapter.text(), text);
    for at in (0..=text.len()).filter(|&at| text.is_char_boundary(at)) {
        let units = text[..at].encode_utf16().count();
        assert_eq!(chapter.utf16_at(at), units);
        assert_eq!(chapter.byte_at(units), at);
    }

    let find = |query: &str| {
        let found = chapter.find(query);
        let parts = found.iter().map(|range| text[range.clone()].to_owned());
        parts.collect::<Vec<_>>()
    };
    assert_eq!(find("CAFE"), ["Caf\u{e9}"]);
    assert_eq!(find("bold and long"), ["bold   and\nlong"]);
    assert_eq!(find("extraordinary"), ["Extra\u{ad}ordinary"]);
    assert!(find("hidden").is_empty() && find("titlecaf").is_empty() && find(" ").is_empty());

    let all = chapter.copy(0..text.len());
    assert_eq!(
        all,
        "A title\nCaf\u{e9} \u{1f600} bold and long.\nExtraordinary"
    );
    let bold = chapter.find("bold").remove(0);
    assert_eq!(chapter.copy(bold.clone()), "bold");
    assert_eq!(chapter.copy(5000..9000), "");
    assert!(chapter.bounds(5000..9000).is_empty());
    assert!(chapter.bounds(text.find("Hidden").unwrap()..20).is_empty());

    // Two letters in bold and two that are not, in the same line.
    for scale in [1.0, 2.0] {
        layout.scale = scale;
        chapter.set_layout(&layout).unwrap();
        let bounds = chapter.bounds(bold.clone());
        assert_eq!(bounds.len(), 1);
        let middle = f32::midpoint(bounds[0].top, bounds[0].bottom);
        assert_eq!(
            chapter.word_at(bounds[0].left + 2.0, middle),
            Some(bold.clone())
        );
        assert_eq!(chapter.word_at(bounds[0].left + 2.0, -50.0), None);
        let (left, right) = (bounds[0].left - 0.5, bounds[0].right + 0.5);
        assert_eq!(chapter.select((right, middle), (left, middle)), bold);
        let everything = chapter.select((-9.0, -9.0), (900.0, 9000.0));
        assert_eq!(chapter.copy(everything), all_of(&chapter));
    }
}

fn all_of(chapter: &EpubChapter) -> &str {
    chapter.copy(0..chapter.text().len())
}

#[test]
fn empty_anchor_at_the_end_stays_on_the_last_line() {
    let source = format!(
        "<html><body>{}<p>Last line: café</p><hr/>\
         <p><span><a id='Page_82'></a></span></p> \n</body></html>",
        "<p>Some words to fill the page.</p>".repeat(20)
    );
    let (mut book, mut layout) = with_chapter(&source, &[]);
    let mut chapter = book.chapter(0, &layout).unwrap();
    for width in [200.0, 500.0] {
        layout.width = width;
        chapter.set_layout(&layout).unwrap();
        let last = chapter.find("café")[0].start;
        let top = chapter.part_top("Page_82").unwrap();
        assert!(top > 0.0);
        assert_eq!(top, chapter.text_top(last).unwrap());
        assert_eq!(chapter.part_top("missing"), None);
    }
}

#[test]
fn end_anchor_follows_the_current_layout() {
    let source =
        "<html><head><style>@media (max-width: 300px) { #wide { display:none } }</style></head>
        <body><p>First</p><p id='wide'>Second</p><a id='end'></a></body></html>";
    let (mut book, mut layout) = with_chapter(source, &[]);
    let mut chapter = book.chapter(0, &layout).unwrap();
    let narrow = chapter.part_top("end").unwrap();
    layout.width = 500.0;
    chapter.set_layout(&layout).unwrap();
    let wide = book.chapter(0, &layout).unwrap().part_top("end").unwrap();
    assert!(wide > narrow);
    assert_eq!(chapter.part_top("end"), Some(wide));
}

#[test]
fn middle_anchor_skips_text_hidden_after_resizing() {
    let source =
        "<html><head><style>@media (min-width: 300px) { #small { display:none } }</style></head>
        <body><p>First</p><a id='here'></a><p id='small'>Second</p><p>Third</p></body></html>";
    let (mut book, mut layout) = with_chapter(source, &[]);
    let mut chapter = book.chapter(0, &layout).unwrap();
    layout.width = 500.0;
    chapter.set_layout(&layout).unwrap();
    let third = chapter.find("Third")[0].start;
    assert_eq!(
        chapter.part_top("here"),
        Some(chapter.text_top(third).unwrap())
    );
}

#[test]
fn comes_back_to_the_same_text() {
    let paragraph = "<p>Some words that need many lines, and then a few more.</p>";
    let chapter = format!(
        "<html><body>{}<p>Before <a id='here'></a>target.</p>{}</body></html>",
        paragraph.repeat(20),
        paragraph.repeat(20)
    );
    let (mut book, mut layout) = with_chapter(&chapter, &[]);
    let mut chapter = book.chapter(0, &layout).unwrap();
    let target = chapter.find("target").remove(0).start;
    for (width, height) in [(200.0, 100.0), (500.0, 300.0), (90.0, 700.0)] {
        (layout.width, layout.height) = (width, height);
        chapter.set_layout(&layout).unwrap();
        let top = chapter.text_top(target).unwrap();
        assert_eq!(chapter.part_top("here"), Some(top));
        let page = chapter.text_page(target);
        let start = chapter.page_top(page).unwrap();
        assert!(start <= top + 3.0 && top < start + height);
        // The start of a page is text of that page.
        for page in 0..chapter.page_count() {
            let at = chapter.text_at(chapter.page_top(page).unwrap()).unwrap();
            assert_eq!(chapter.text_page(at), page);
        }
    }
    assert_eq!(chapter.part_top("nothing"), None);
    assert_eq!(chapter.text_at(1e9), None);
}

#[test]
fn finds_links_and_pictures() {
    let chapter = "<html><body><img src='no.png' style='display:none'/>
        <p><a href='b.xhtml#x'>A link that goes on in the next line</a> and <a name='y'>no</a></p>
        <a href='https://example.com'><img src='../img/red.png' style='width:20px;height:30px'/>
        </a></body></html>";
    let (mut book, layout) = with_chapter(chapter, &[("OPS/img/red.png", &png(255))]);
    let chapter = book.chapter(0, &layout).unwrap();
    let links = chapter.links();
    assert_eq!(links.len(), 2);
    assert_eq!(links[0].reference, "b.xhtml#x");
    assert_eq!(links[0].bounds.len(), 2);
    assert!(links[0].bounds[0].bottom <= links[0].bounds[1].top);
    assert!(links[0].bounds.iter().all(|line| line.right <= 200.0));
    let pictures = chapter.pictures();
    assert_eq!((pictures.len(), pictures[0]), (2, None));
    assert_eq!(links[1].bounds, [pictures[1].unwrap()]);
}

#[test]
fn draws_marks_over_the_text() {
    let chapter = "<html><body><p>One two three</p></body></html>";
    let (mut book, mut layout) = with_chapter(chapter, &[]);
    let mut chapter = book.chapter(0, &layout).unwrap();
    let range = chapter.find("two").remove(0);
    chapter.set_marks(&[EpubMark {
        range: range.clone(),
        paper: [255, 220, 0],
        ink: [0, 0, 90],
    }]);
    for paper in [[255; 3], [20, 20, 20]] {
        layout.style = EpubStyle::Reader(ReaderStyle {
            paper,
            ink: [128, 128, 128],
            ..ReaderStyle::default()
        });
        chapter.set_layout(&layout).unwrap();
        let bounds = chapter.bounds(range.clone())[0];
        let image = chapter.draw(0.0, 100.0).unwrap();
        let (left, top) = (bounds.left.ceil() as u32, bounds.top.ceil() as u32);
        assert_eq!(pixel(&image, left + 1, top + 1), [255, 220, 0]);
        assert_eq!(pixel(&image, left - 3, top + 1), paper);
        let middle = f32::midpoint(bounds.top, bounds.bottom) as u32;
        let row = (left..bounds.right as u32).map(|x| pixel(&image, x, middle + 1));
        assert!(row.into_iter().any(|color| color[0] < 60));
        // The same in its page.
        let page = chapter.draw_page(0).unwrap();
        assert_eq!(pixel(&page, left + 1, top + 1), [255, 220, 0]);
    }
}

#[test]
fn stops_before_what_needs_too_much() {
    let repeat = |part: &str, times: usize| part.repeat(times);
    for body in [
        repeat("<div>", 70),
        repeat("<b>", 100_000),
        repeat("<p>x</p>", 150_000),
        repeat("<br/>", 40_000),
        repeat("x", 60_000),
        format!("<p {}>x</p>", repeat("a='' ", 20_000)),
        "<hr style='height:1e30px'/>".to_owned(),
        format!(
            "<p style='box-shadow:0 0 9px red{}'>x</p>",
            repeat(",0 0 9px red", 600)
        ),
    ] {
        let (mut book, layout) = with_chapter(&format!("<html><body>{body}"), &[]);
        let result = book.chapter(0, &layout);
        assert!(matches!(result, Err(Error::TooLarge)), "{}", &body[..20]);
    }
    // A style sheet that never ends is left out, and the text can be read.
    let link = "<html><head><link rel='stylesheet' href='../a.css'/></head><body>x</body></html>";
    let sheet = repeat("a,b,c{x:y;", 1000);
    let (mut book, layout) = with_chapter(link, &[("OPS/a.css", sheet.as_bytes())]);
    assert_eq!(book.chapter(0, &layout).unwrap().find("x").len(), 1);
    // This long text is not shown, so it is not a word.
    let style = format!(
        "<html><head><style>/*{}*/</style></head>",
        repeat("x", 90_000)
    );
    let (mut book, layout) = with_chapter(&style, &[]);
    book.chapter(0, &layout).unwrap();
}

#[test]
fn does_not_fill_the_stack() {
    // The smallest stack of the main thread, that of Windows.
    let thread = std::thread::Builder::new().stack_size(1 << 20);
    let work = || {
        for style in [
            "display:block",
            "display:inline",
            "display:inline-block",
            "display:flex",
            "display:grid",
            "display:table",
            "display:table-cell",
            "float:left",
            "position:absolute",
            "overflow:hidden;opacity:.9",
            "column-count:2",
        ] {
            let chapter = format!(
                "<html><head><style>i{{{style}}} @media screen{{{}</style></head><body>{}x",
                "@media screen{".repeat(20_000),
                "<i>".repeat(60)
            );
            let (mut book, layout) = with_chapter(&chapter, &[]);
            let mut chapter = book.chapter(0, &layout).unwrap();
            chapter.draw_page(0).unwrap();
            chapter.select((0.0, 0.0), (90.0, 90.0));
        }
        for (open, close) in [
            ("<msqrt>", "</msqrt>"),
            ("<mfenced>", "</mfenced>"),
            ("<mover>", "<mo>¯</mo></mover>"),
            ("<mtable><mtr><mtd>", "</mtd></mtr></mtable>"),
            ("<msup><mo>(</mo><mrow>", "</mrow></msup>"),
        ] {
            let times = 57 / open.matches('<').count();
            let formula = format!("{}<mi>x</mi>{}", open.repeat(times), close.repeat(times));
            let chapter = format!(
                "<html xmlns='http://www.w3.org/1999/xhtml'><body><p>
                <math xmlns='http://www.w3.org/1998/Math/MathML'>{formula}</math></p></body></html>"
            );
            let (mut book, layout) = with_chapter(&chapter, &[]);
            let mut chapter = book.chapter(0, &layout).unwrap();
            chapter.draw_page(0).unwrap();
        }
        // Each group has the one before, so what is drawn is deeper than the file.
        let groups = |inside: &str| format!("{}{inside}{}", "<g>".repeat(50), "</g>".repeat(50));
        let mut drawing = format!("<g id='g0'>{}</g>", groups("<text>x</text>"));
        for number in 1..20 {
            let inside = groups(&format!("<use href='#g{}'/>", number - 1));
            drawing += &format!("<g id='g{number}'>{inside}</g>");
        }
        let chapter = format!(
            "<html xmlns='http://www.w3.org/1999/xhtml'><body>
            <svg xmlns='http://www.w3.org/2000/svg'>{drawing}</svg></body></html>"
        );
        let (mut book, layout) = with_chapter(&chapter, &[]);
        if let Ok(mut chapter) = book.chapter(0, &layout) {
            chapter.draw_page(0).unwrap();
        }
    };
    thread.spawn(work).unwrap().join().unwrap();
}

#[test]
fn does_not_read_pictures_as_styles() {
    // After the end of the picture there is what no style sheet can have. The quotes
    // close those that its bytes could open.
    let chapter = "<html><body><img src='../a.png' style='width:90px;height:90px'/>";
    for quote in ["", "'", "\""] {
        let mut picture = png(255);
        picture.extend(format!("{quote}{{}}{}", "a,b,c{x:y;".repeat(1000)).bytes());
        let (mut book, layout) = with_chapter(chapter, &[("OPS/a.png", &picture)]);
        let mut chapter = book.chapter(0, &layout).unwrap();
        assert_eq!(pixel(&chapter.draw(0.0, 100.0).unwrap(), 20, 50), RED);
    }
}

#[test]
fn draws_webp_pictures() {
    let mut picture = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(20, 30, image::Rgb([255, 0, 0]))
        .write_to(&mut picture, image::ImageFormat::WebP)
        .unwrap();
    let chapter = "<html><body><img src='../a.webp'/></body></html>";
    let (mut book, layout) = with_chapter(chapter, &[("OPS/a.webp", picture.get_ref())]);
    let mut chapter = book.chapter(0, &layout).unwrap();
    assert_eq!(pixel(&chapter.draw(0.0, 100.0).unwrap(), 10, 30), RED);
}

const FIXED: &str = "<meta property='rendition:layout'>pre-paginated</meta>";
/// A page of 100 by 400 with a blue square, and a word at its right.
const FIXED_PAGE: &str =
    "<html><head><meta name='viewport' content='width=100, height=400'/><style>
    div{position:absolute;left:0;top:200px;width:40px;height:40px;background:blue}
    a{position:absolute;left:50px;top:200px;font-size:20px;line-height:40px}</style></head>
    <body><div id='square'></div><a href='b.xhtml'>one</a></body></html>";

#[test]
fn fits_pages_with_a_fixed_design() {
    let (mut book, mut layout) = with_design(FIXED, "", FIXED_PAGE, &[]);
    assert!(book.info().fixed_layout);
    layout.style = EpubStyle::Reader(ReaderStyle {
        paper: [1, 2, 3],
        ..ReaderStyle::default()
    });
    let mut chapter = book.chapter(0, &layout).unwrap();
    assert!(chapter.is_fixed());
    assert_eq!((chapter.page_count(), chapter.height()), (1, 100.0));
    assert_eq!(chapter.page_origin(0), Some(0.0));
    // The page takes 25 of the 200 pixels, in the middle, and only what is around has the
    // colors of the reader.
    let image = chapter.draw_page(0).unwrap();
    assert_eq!((image.width(), image.height()), (200, 100));
    assert_eq!(pixel(&image, 80, 55), [1, 2, 3]);
    assert_eq!(pixel(&image, 120, 55), [1, 2, 3]);
    assert_eq!(pixel(&image, 92, 55), BLUE);
    assert_eq!(pixel(&image, 92, 20), WHITE);
    // A part of the strip that starts before it.
    let image = chapter.draw(-20.0, 90.0).unwrap();
    assert_eq!(pixel(&image, 92, 10), [1, 2, 3]);
    assert_eq!(pixel(&image, 92, 75), BLUE);

    assert_eq!(chapter.part_top("square"), Some(50.0));
    let word = chapter.find("one")[0].clone();
    let bounds = chapter.bounds(word.clone())[0];
    assert!((bounds.left - 100.0).abs() < 0.5, "{bounds:?}");
    assert!(bounds.top > 50.0 && bounds.bottom < 60.0, "{bounds:?}");
    assert_eq!(chapter.links()[0].bounds, [bounds]);
    assert_eq!(chapter.word_at(bounds.left + 1.0, 55.0), Some(word));

    // Wider than high, it is in the middle too.
    (layout.width, layout.height) = (50.0, 300.0);
    layout.scale = 2.0;
    chapter.set_layout(&layout).unwrap();
    assert_eq!(
        (chapter.height(), chapter.page_origin(0)),
        (200.0, Some(-50.0))
    );
    let image = chapter.draw_page(0).unwrap();
    assert_eq!((image.width(), image.height()), (100, 600));
    assert_eq!(pixel(&image, 10, 90), [1, 2, 3]);
    assert_eq!(pixel(&image, 10, 100 + 2 * 105), BLUE);
}

#[test]
fn knows_which_pages_have_a_fixed_design() {
    let is_fixed = |metadata, properties, chapter, files| {
        let (mut book, layout) = with_design(metadata, properties, chapter, files);
        book.chapter(0, &layout).unwrap().is_fixed()
    };
    let apple = b"<display_options><platform name='*'><option name='fixed-layout'>true</option>
        </platform></display_options>";
    let apple = [(
        "META-INF/com.apple.ibooks.display-options.xml",
        apple.as_slice(),
    )];
    assert!(is_fixed(FIXED, "", FIXED_PAGE, &[]));
    assert!(is_fixed(
        "<meta name='fixed-layout' content='true'/>",
        "",
        FIXED_PAGE,
        &[]
    ));
    assert!(is_fixed("", "", FIXED_PAGE, &apple));
    assert!(is_fixed(
        "",
        "rendition:layout-pre-paginated",
        FIXED_PAGE,
        &[]
    ));
    assert!(!is_fixed(
        FIXED,
        "rendition:layout-reflowable",
        FIXED_PAGE,
        &[]
    ));
    assert!(!is_fixed("", "", FIXED_PAGE, &[]));
    // Without a size, it is read as any other.
    let page = "<html><body>Text</body></html>";
    assert!(!is_fixed(FIXED, "", page, &[]));
    let size = format!("{FIXED}<meta name='original-resolution' content='600x800'/>");
    assert!(is_fixed(&size, "", page, &[]));
}

#[test]
fn draws_vector_pictures_and_finds_their_text() {
    let file = b"<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'>
        <rect width='20' height='20' fill='blue'/></svg>";
    let chapter = "<html xmlns='http://www.w3.org/1999/xhtml'><body>
        <img src='../a.svg' style='display:block'/>
        <svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink'
        width='160' height='50' viewBox='0 0 320 100' style='display:block'>
        <style>rect{fill:#f00}</style><rect width='40' height='100'/>
        <a xlink:href='b.xhtml'><text x='100' y='40' font-size='30'>Two <tspan>words</tspan></text></a>
        <text x='100' y='90' font-size='30'>below</text></svg></body></html>";
    let (mut book, mut layout) = with_chapter(chapter, &[("OPS/a.svg", file)]);
    layout.height = 200.0;
    let mut chapter = book.chapter(0, &layout).unwrap();
    let image = chapter.draw_page(0).unwrap();
    assert_eq!(pixel(&image, 10, 28), BLUE);
    assert_eq!(pixel(&image, 10, 60), RED);

    let found = chapter.find("two words");
    assert_eq!(found.len(), 1);
    assert_eq!(chapter.copy(found[0].clone()), "Two words");
    let bounds = chapter.bounds(found[0].clone());
    // One line, that starts at 100 / 2, with its letters over 38 + 40 / 2.
    assert_eq!(bounds.len(), 1, "{bounds:?}");
    assert!((bounds[0].left - 50.0).abs() < 1.0, "{bounds:?}");
    assert!(
        bounds[0].top < 50.0 && bounds[0].bottom > 58.0,
        "{bounds:?}"
    );
    assert!(chapter.find("rect").is_empty());

    let word = chapter.word_at(bounds[0].left + 2.0, 55.0).unwrap();
    assert_eq!(chapter.copy(word), "Two");
    let selected = chapter.select((bounds[0].left, 55.0), (190.0, 82.0));
    assert_eq!(chapter.copy(selected), "Two words\nbelow");
    let below = chapter.text_at(65.0).unwrap();
    assert!(chapter.text()[below..].starts_with("below"));
}

#[test]
fn stops_before_drawings_that_need_too_much() {
    let line = "<path d='M0 0H700' stroke='red' stroke-dasharray='.0001'/>";
    let layers = "<g opacity='.5'><rect width='9' height='9'/><rect width='9' height='9'/></g>";
    for drawing in [line.to_owned(), layers.repeat(6000)] {
        let chapter = format!(
            "<html xmlns='http://www.w3.org/1999/xhtml'><body>
            <svg xmlns='http://www.w3.org/2000/svg' width='90' height='90'>{drawing}</svg>
            </body></html>"
        );
        let (mut book, layout) = with_chapter(&chapter, &[]);
        assert!(matches!(book.chapter(0, &layout), Err(Error::TooLarge)));
    }
}

#[test]
fn cuts_words_at_the_end_of_lines() {
    let words = "extensive wonderful unbelievable characteristics ".repeat(20);
    let page = |rule: &str, words: &str| {
        format!(
            "<html lang='en'><head><style>p{{{rule}}} b{{hyphens:none}}</style></head>
            <body><p>{words}</p></body></html>"
        )
    };
    let open = |chapter: &str| {
        let (mut book, mut layout) = with_chapter(chapter, &[]);
        layout.width = 220.0;
        layout.height = 5000.0;
        layout.margin = 20.0;
        book.chapter(0, &layout).unwrap()
    };
    // Which words are cut depends on the font, so it looks for a width that cuts one.
    let widths = || (0..40).map(|step| 180.0 + step as f32 * 5.0);
    let with_width = |chapter: &mut EpubChapter, width| {
        let layout = EpubLayout {
            width,
            ..chapter.layout().clone()
        };
        chapter.set_layout(&layout).unwrap();
        let mut words = chapter.find("wonderful").into_iter();
        words.find(|word| chapter.bounds(word.clone()).len() == 2)
    };
    let mut cut = open(&page("-epub-hyphens: auto", &words));
    let mut whole = open(&page("", &words));
    // It takes less space, and nothing else changes for who uses the text.
    let mut heights = (0.0, 0.0);
    for width in widths() {
        with_width(&mut cut, width);
        assert_eq!(with_width(&mut whole, width), None);
        heights = (heights.0 + cut.height(), heights.1 + whole.height());
    }
    assert!(heights.0 < heights.1, "{heights:?}");
    assert_eq!(cut.text(), whole.text());
    let found = cut.find("wonderful");
    assert_eq!((found.len(), &found), (20, &whole.find("wonderful")));
    let split = widths().find_map(|width| with_width(&mut cut, width));
    let split = split.expect("no word is in two lines");
    assert_eq!(cut.copy(split.clone()), "wonderful");
    let parts = cut.bounds(split.clone());
    for part in &parts {
        let middle = f32::midpoint(part.top, part.bottom);
        assert_eq!(cut.word_at(part.left + 2.0, middle), Some(split.clone()));
    }
    let start = (parts[0].left + 1.0, parts[0].top + 5.0);
    let end = (parts[1].right - 1.0, parts[1].bottom - 5.0);
    assert_eq!(cut.select(start, end), split);

    // The hyphen is after the letters of the line.
    let is_drawn = |chapter: &mut EpubChapter, line: Rect| {
        let image = chapter.draw(line.top, line.bottom - line.top).unwrap();
        let from = line.right.ceil() as u32;
        (from..from + 5).any(|x| (0..image.height()).any(|y| pixel(&image, x, y)[0] < 128))
    };
    assert!(is_drawn(&mut cut, parts[0]));

    // Those of the book are shown too, and some elements do not want them.
    let mut own = open(&page("", &words.replace("wonder", "wonder\u{ad}")));
    let is_cut = widths().any(|width| {
        let word = with_width(&mut own, width);
        word.is_some_and(|word| {
            let line = own.bounds(word)[0];
            is_drawn(&mut own, line)
        })
    });
    assert!(is_cut);
    // The reader can ask for them, and go back.
    let mut reader = open(&page("", &words));
    let layout = |hyphens| EpubLayout {
        style: EpubStyle::Reader(ReaderStyle {
            hyphens,
            font_size: 16.0,
            ..ReaderStyle::default()
        }),
        ..cut.layout().clone()
    };
    let mut places = Vec::new();
    for hyphens in [false, true, false] {
        reader.set_layout(&layout(hyphens)).unwrap();
        assert_eq!(reader.text(), whole.text());
        let words = reader.find("wonderful").into_iter();
        places.push(words.map(|word| reader.bounds(word)).collect::<Vec<_>>());
    }
    assert_ne!(places[0], places[1]);
    assert!(places[1].iter().any(|word| word.len() == 2));
    assert_eq!(places[0], places[2]);
    let mut bold = open(&page("hyphens: auto", &format!("<b>{words}</b>")));
    assert!(widths().all(|width| with_width(&mut bold, width).is_none()));
}

#[test]
fn draws_readings_over_their_letters() {
    let page = |text: &str| {
        format!(
            "<html xmlns='http://www.w3.org/1999/xhtml'><head><style>
            p{{font-size:30px;margin:20px 0}} rt{{color:red}}</style></head>
            <body><p>{text}</p></body></html>"
        )
    };
    let open = |text: &str| {
        let (mut book, layout) = with_chapter(&page(text), &[]);
        book.chapter(0, &layout).unwrap()
    };
    let bounds = |chapter: &EpubChapter, word| chapter.bounds(chapter.find(word)[0].clone())[0];
    let mut chapter = open("a <ruby>word<rp>(</rp><rt>MM</rt><rp>)</rp></ruby> then");
    // They take no place in the line, and are not copied with the text.
    let plain = open("a <span>word</span> then");
    let left = |chapter: &EpubChapter| bounds(chapter, "then").left;
    assert!((left(&chapter) - left(&plain)).abs() < 0.1);
    assert!(chapter.text().contains("MM"));
    let all = 0..chapter.text().len();
    assert_eq!(chapter.copy(all).trim(), "a word then");
    let is_red = |[red, green, _]: [u8; 3]| red > 200 && green < 100;
    let word = bounds(&chapter, "word");
    let image = chapter.draw(0.0, 100.0).unwrap();
    let mut places = Vec::new();
    for y in 0..image.height() {
        places.extend(
            (0..200)
                .filter(|&x| is_red(pixel(&image, x, y)))
                .map(|x| (x, y)),
        );
    }
    assert!(!places.is_empty());
    let middle = f32::midpoint(word.top, word.bottom);
    let (left, right) = (word.left as u32, word.right.ceil() as u32);
    assert!(
        places
            .iter()
            .all(|&(x, y)| x >= left && x <= right && (y as f32) < middle)
    );

    // A long one separates its letters from the others.
    let long = open("a <ruby>word<rt>MMMMMMMMMMMMMM</rt></ruby> then");
    let gap = |chapter: &EpubChapter| bounds(chapter, "word").left - bounds(chapter, "a").right;
    assert!(gap(&long) > gap(&plain) + 5.0);
    // Each one has its letters, also when they are apart.
    open("<ruby><rb>a</rb><rb>b</rb><rt>c</rt><rt>d</rt><rt>e</rt></ruby><ruby><rt>f</rt></ruby>");
}

#[test]
fn draws_text_from_top_to_bottom() {
    let page = |style: &str| {
        let words = "some wonderful words ".repeat(20);
        format!(
            "<html xmlns='http://www.w3.org/1999/xhtml'><head><style>{style}
            p{{margin:0}} div{{background:red;width:20px;height:30px}}</style></head>
            <body><div></div><p>{words}</p><p id='end'><a href='http://a.org/'>last</a></p>
            </body></html>"
        )
    };
    let (mut book, layout) = with_chapter(&page("html{-epub-writing-mode:vertical-rl}"), &[]);
    let layout = EpubLayout {
        height: 150.0,
        margin: 10.0,
        ..layout
    };
    let mut chapter = book.chapter(0, &layout).unwrap();
    assert!(chapter.is_vertical());
    let pages = chapter.page_count();
    assert!(pages > 1);
    assert_eq!(chapter.height(), pages as f32 * 150.0);
    assert_eq!(chapter.page_top(1), Some(150.0));
    assert_eq!(chapter.page_at(151.0), 1);

    // It starts at the right, under the margin.
    let image = chapter.draw_page(0).unwrap();
    assert_eq!((image.width(), image.height()), (200, 150));
    assert_eq!(pixel(&image, 180, 25), RED);
    assert_eq!(pixel(&image, 195, 25), WHITE);
    assert_eq!(pixel(&image, 180, 5), WHITE);

    // The lines go to the left, and then to the next page.
    let found = chapter.find("wonderful");
    let mut last = (0, 0.0);
    for word in &found {
        let place = chapter.bounds(word.clone())[0];
        assert!(place.bottom - place.top > place.right - place.left);
        let number = chapter.text_page(word.start);
        assert_eq!(chapter.page_at(place.top), number);
        let order = (number, -place.left);
        assert!(order >= last || last == (0, 0.0), "{order:?} {last:?}");
        last = order;
        let x = f32::midpoint(place.left, place.right);
        let y = place.top + 1.0;
        assert_eq!(chapter.word_at(x, y), Some(word.clone()));
        assert_eq!(chapter.select((x, y), (x, place.bottom - 1.0)), *word);
    }
    assert_eq!(last.0, chapter.text_page(found.last().unwrap().start));
    assert_eq!(chapter.links().len(), 1);
    let end = chapter.part_top("end").unwrap();
    assert_eq!(chapter.page_at(end), pages - 1);

    // The strip is the pages, one under another, and the marks go with the text.
    let mark = EpubMark {
        range: found[0].clone(),
        paper: [0, 0, 255],
        ink: [0, 0, 0],
    };
    chapter.set_marks(&[mark]);
    let place = chapter.bounds(found[0].clone())[0];
    let strip = chapter.draw(0.0, 300.0).unwrap();
    let (x, y) = (place.left.ceil() as u32, place.top.ceil() as u32);
    assert_eq!(pixel(&strip, x, y), BLUE);
    for page in 0..2 {
        let image = chapter.draw_page(page).unwrap();
        let size = image.rgba().len();
        assert!(strip.rgba()[page * size..(page + 1) * size] == *image.rgba());
    }

    // The body decides over the rest, and other books are as always.
    let style = "html{writing-mode:vertical-rl} body{writing-mode:horizontal-tb}";
    for style in ["", style] {
        let (mut book, layout) = with_chapter(&page(style), &[]);
        assert!(!book.chapter(0, &layout).unwrap().is_vertical());
    }
}

#[test]
fn writes_formulas() {
    let page = |formula: &str| {
        format!(
            "<html xmlns='http://www.w3.org/1999/xhtml'><head><style>
            body{{font-size:20px;line-height:1.5}} p{{margin:0}} math{{color:red}}</style></head>
            <body><p>before <math xmlns='http://www.w3.org/1998/Math/MathML'>{formula}</math>
            after</p></body></html>"
        )
    };
    let open = |formula: &str| {
        let (mut book, layout) = with_chapter(&page(formula), &[]);
        let layout = EpubLayout {
            width: 400.0,
            height: 300.0,
            ..layout
        };
        book.chapter(0, &layout).unwrap()
    };
    let bounds = |chapter: &EpubChapter, word| {
        let found = chapter.find(word);
        assert_eq!(found.len(), 1, "{word}");
        chapter.bounds(found[0].clone())[0]
    };
    let middle = |place: Rect| f32::midpoint(place.top, place.bottom);
    let reds = |chapter: &mut EpubChapter, area: Rect| {
        let image = chapter.draw(0.0, 300.0).unwrap();
        let rows = area.top.max(0.0) as u32..area.bottom as u32;
        let is_red = |[red, green, _]: [u8; 3]| red > 200 && green < 130;
        rows.flat_map(|y| (area.left as u32..area.right as u32).map(move |x| (x, y)))
            .filter(|&(x, y)| is_red(pixel(&image, x, y)))
            .count()
    };

    // One over the other, with a line between, and in the line of the text.
    let mut fraction = open("<mfrac><mi>Q</mi><mrow><mn>7</mn><mo>+</mo><mi>w</mi></mrow></mfrac>");
    let (up, down) = (bounds(&fraction, "Q"), bounds(&fraction, "7"));
    assert!(up.bottom < down.bottom - 5.0 && up.left > down.left);
    let (before, after) = (bounds(&fraction, "before"), bounds(&fraction, "after"));
    assert_eq!(middle(before), middle(after));
    assert!(middle(up) < middle(before) && middle(down) > middle(before));
    assert!(before.right < down.left && bounds(&fraction, "w").right < after.left);
    let line = Rect {
        left: down.left,
        top: middle(before) - 3.0,
        right: bounds(&fraction, "w").right,
        bottom: middle(before) + 5.0,
    };
    assert!(reds(&mut fraction, line) as f32 > (line.right - line.left) * 0.7);
    // It is read in order, and what is added is not of the book.
    let all = 0..fraction.text().len();
    assert_eq!(fraction.copy(all).trim(), "before Q7+w after");
    let fenced = open("<mfenced open='['><mi>a</mi><mi>b</mi></mfenced>");
    assert!(!fenced.text().contains(['[', ')', ',']));
    assert!(bounds(&fenced, "after").left > bounds(&open("<mi>a</mi><mi>b</mi>"), "after").left);

    // Smaller, higher and lower.
    let scripts = open("<msubsup><mi>M</mi><mn>4</mn><mn>9</mn></msubsup>");
    let [base, low, high] = ["M", "4", "9"].map(|word| bounds(&scripts, word));
    assert!(middle(high) < middle(base) && middle(low) > middle(base));
    assert!(low.left >= base.right - 1.0 && high.bottom - high.top < base.bottom - base.top);

    // Cells in columns, and brackets as tall as the rows.
    let cell = |text: &str| format!("<mtd><mn>{text}</mn></mtd>");
    let rows = ["1", "2222", "3", "4"].map(cell);
    let rows = format!(
        "<mo>[</mo><mtable><mtr>{}{}</mtr><mtr>{}{}</mtr></mtable>",
        rows[0], rows[1], rows[2], rows[3]
    );
    let mut table = open(&rows);
    let [a, b, c, d] = ["1", "2222", "3", "4"].map(|word| bounds(&table, word));
    assert_eq!((middle(a), middle(c)), (middle(b), middle(d)));
    assert!(middle(c) > middle(a) + 10.0 && a.right < b.left && a.left == c.left);
    let bracket = Rect {
        left: bounds(&table, "before").right,
        top: a.top,
        right: a.left,
        bottom: c.bottom,
    };
    assert!(reds(&mut table, bracket) as f32 > (middle(c) - middle(a)) * 1.5);

    // A wide one is made smaller, and comes back when there is space.
    let long = "<mi>x</mi><mo>+</mo>".repeat(8) + "<mi>Z</mi>";
    let mut long = open(&long);
    let wide = bounds(&long, "Z");
    let layout = long.layout().clone();
    let narrow = EpubLayout {
        width: 160.0,
        ..layout.clone()
    };
    long.set_layout(&narrow).unwrap();
    let small = bounds(&long, "Z");
    let is_smaller = small.bottom - small.top < wide.bottom - wide.top;
    assert!(small.right <= 160.5 && is_smaller, "{small:?} {wide:?}");
    long.set_layout(&layout).unwrap();
    assert_eq!(bounds(&long, "Z"), wide);

    // Those that make no sense do not matter.
    open("<mfrac/><msup/><mroot/><mtable/><mfenced/><mmultiscripts/><munderover/><mtr/>");
}

#[test]
fn draws_the_rest_of_a_page_with_a_damaged_font() {
    let chapter = "<html><head><style>@font-face{font-family:F;src:url(f.otf)}\
        p{font:200px F;margin:0;color:red}div{height:50px;background:blue}</style></head>\
        <body><p>\u{2022}</p><div></div></body></html>";
    let count = |font: &[u8]| {
        let (mut book, mut layout) = with_chapter(chapter, &[("OPS/text/f.otf", font)]);
        layout.height = 400.0;
        let mut chapter = book.chapter(0, &layout).unwrap();
        let image = chapter.draw_page(0).unwrap();
        let pixels = image.rgba().as_chunks::<4>().0;
        let of = |color| pixels.iter().filter(|&&pixel| pixel == color).count();
        assert_eq!(of([0, 0, 255, 255]), 50 * 200);
        of([255, 0, 0, 255])
    };
    let whole = blitz_dom::BULLET_FONT;
    let red = count(whole);
    assert!(red > 1000);
    let place = |bytes: &[u8]| {
        let mut all = whole.windows(bytes.len());
        all.position(|part| part == bytes).unwrap()
    };
    // The start of the drawing of the letter.
    let mut damaged = whole.to_vec();
    let start = place(&[0xf6, 0xf8, 0x2c, 0xf7, 0x4b, 0x15]);
    damaged[start..start + 300].fill(10);
    assert_eq!(count(&damaged), 0);
    // The size of its letters: another font is used.
    let mut damaged = whole.to_vec();
    damaged[place(b"head")] = b'x';
    assert!(![0, red].contains(&count(&damaged)));
}

#[test]
fn leaves_out_drawings_that_never_end() {
    let masks: String = (0..40)
        .map(|level| {
            let used = format!("<rect mask='url(#m{})' width='9' height='9'/>", level + 1);
            format!("<mask id='m{level}'>{}</mask>", used.repeat(2))
        })
        .collect();
    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='50' height='50'>{masks}\
         <rect mask='url(#m0)' width='50' height='50'/></svg>"
    );
    let chapter = format!("<p>Before</p>{svg}<img src='a.svg'/><p>After</p>");
    let (mut book, layout) = with_chapter(&chapter, &[("OPS/text/a.svg", svg.as_bytes())]);
    let mut chapter = book.chapter(0, &layout).unwrap();
    assert_eq!(chapter.find("After").len(), 1);
    chapter.draw_page(0).unwrap();
}

#[test]
fn places_text_that_goes_to_the_other_side() {
    // From left to right, with the numbers in the order of the text.
    let order = |chapter: &str| {
        let (mut book, mut layout) = with_chapter(&format!("<body>{chapter}</body>"), &[]);
        layout.width = 600.0;
        let mut chapter = book.chapter(0, &layout).unwrap();
        chapter.draw_page(0).unwrap();
        let text = chapter.text().to_owned();
        assert!(!text.contains(['\u{2066}', '\u{2067}', '\u{2069}']));
        let mut places: Vec<_> = text
            .char_indices()
            .filter(|(_, letter)| !letter.is_whitespace())
            .map(|(at, letter)| {
                let bounds = chapter.bounds(at..at + letter.len_utf8());
                ((bounds[0].left * 10.0) as i32, letter)
            })
            .collect();
        places.sort_unstable();
        let line: String = places.iter().map(|(_, letter)| letter).collect();
        (line, places[0].0 < 1000)
    };
    let line = |chapter: &str| order(chapter).0;
    // Without saying that the name is apart, the number goes with it.
    assert_eq!(line("<p dir='rtl'>א ab: 3 ב</p>"), "בab:3א");
    assert_eq!(line("<p dir='rtl'>א <bdi>ab</bdi>: 3 ב</p>"), "ב3:abא");
    assert_eq!(
        line("<p dir='rtl'>א <i dir='LTR'>ab!</i>: 3 ב</p>"),
        "ב3:ab!א"
    );
    assert_eq!(line("<p>a <span dir='rtl'>אב!</span> 1</p>"), "a!בא1");
    assert_eq!(line("<p>a <bdo dir='rtl'>bcd</bdo> e</p>"), "adcbe");
    assert_eq!(line("<p>a <bdo dir='ltr'>אבג</bdo> e</p>"), "aאבגe");
    // It follows the first letter that is not of something apart.
    assert_eq!(
        order("<p dir='auto'>1 <bdi>a</bdi> אב</p>"),
        ("באa1".into(), false)
    );
    assert_eq!(
        order("<div dir='rtl'><p dir='auto'>1 a</p></div>"),
        ("1a".into(), true)
    );
}

#[test]
fn leaves_space_around_a_part_of_a_line() {
    let open = |chapter: &str| {
        let style = "<style>body{font:20px serif}p{margin:0}</style>";
        let (mut book, mut layout) = with_chapter(&format!("{style}<body>{chapter}</body>"), &[]);
        layout.width = 600.0;
        book.chapter(0, &layout).unwrap()
    };
    let left = |chapter: &EpubChapter, word: &str| {
        let found = chapter.find(word)[0].clone();
        chapter.bounds(found)[0].left
    };
    let plain = open("<p>one <i>two</i> six</p>");
    for (style, before, after) in [
        ("margin:0 30px 0 1em", 20.0, 50.0),
        ("padding-left:10%", 60.0, 60.0),
        ("border-right:5px solid red", 0.0, 5.0),
        ("border-left:5px none red", 0.0, 0.0),
        ("margin-left:-10px", -10.0, -10.0),
        ("display:inline-block;margin-left:7px", 7.0, 7.0),
    ] {
        // The spaces of the book do not count twice.
        for text in ["two", "\n two\n "] {
            let chapter = open(&format!("<p>one <i style='{style}'>{text}</i> six</p>"));
            let moved = |word| left(&chapter, word) - left(&plain, word);
            assert!(
                (moved("two") - before).abs() < 0.6,
                "{style} {}",
                moved("two")
            );
            assert!(
                (moved("six") - after).abs() < 0.6,
                "{style} {}",
                moved("six")
            );
        }
    }
    // The text and its places are still those of the book.
    let chapter = open("<p>a<b style='margin:0 9px'> b </b>c</p>");
    assert_eq!(chapter.text(), "a b c");
    assert_eq!(chapter.copy(0..5), "a b c");
    // It follows the size of the letters.
    let mut chapter = open("<p>one <i style='margin-left:2em'>two</i></p>");
    let mut layout = chapter.layout().clone();
    let space = |chapter: &EpubChapter| left(chapter, "two") - left(chapter, "one");
    let old = space(&chapter);
    layout.style = EpubStyle::Reader(ReaderStyle {
        font_size: 40.0,
        ..Default::default()
    });
    chapter.set_layout(&layout).unwrap();
    assert!(space(&chapter) > old + 30.0);
}

#[test]
fn does_not_cut_a_line_next_to_a_frame() {
    let words = "aa<b style='padding:0 3px'>bb</b>cc ".repeat(40);
    let (mut book, layout) = with_chapter(&format!("<p>{words}</p>"), &[]);
    let chapter = book.chapter(0, &layout).unwrap();
    let text = chapter.text().to_owned();
    let mut lines = Vec::new();
    for (start, _) in text.match_indices("aabbcc") {
        let bounds = chapter.bounds(start..start + 6);
        assert!(bounds.iter().all(|part| part.top == bounds[0].top));
        lines.push(bounds[0].top as i32);
    }
    lines.dedup();
    assert!(lines.len() > 5);
}

#[test]
fn draws_a_frame_around_some_words() {
    let chapter = "<style>body{margin:0}p{margin:20px 0;font:20px serif;color:white}</style>\
        <p>a <span style='border:3px solid red;border-bottom-color:blue;padding:4px 10px;\
        background:#0f0'>b</span></p>";
    let (mut book, layout) = with_chapter(chapter, &[]);
    let mut chapter = book.chapter(0, &layout).unwrap();
    let letter = chapter.bounds(2..3)[0];
    let image = chapter.draw(0.0, 100.0).unwrap();
    let middle = f32::midpoint(letter.top, letter.bottom) as u32;
    let (left, right) = (letter.left.round() as u32, letter.right.round() as u32);
    for (x, color) in [
        (left - 5, [0, 255, 0]),
        (left - 12, RED),
        (left - 16, WHITE),
        (right + 5, [0, 255, 0]),
        (right + 12, RED),
        (right + 16, WHITE),
    ] {
        assert_eq!(pixel(&image, x, middle), color, "{x} {left} {right}");
    }
    let column: Vec<_> = (0..100).map(|y| pixel(&image, left - 5, y)).collect();
    let count = |color| column.iter().filter(|&&other| other == color).count();
    assert_eq!((count(RED), count([0, 0, 255])), (3, 3));
    assert!(count([0, 255, 0]) > 24);
}

#[test]
fn draws_signs_next_to_the_letters() {
    // The signs are red, and the letters are not.
    let look = |start: &str, style: &str, text: &str| {
        let chapter = format!(
            "<html><head><link rel='stylesheet' href='a.css'/>\
             <style>{start}body{{font:40px/2 serif;margin:0}}</style></head>\
             <body><p style='margin:0'>\u{4e00}<b>{text}</b></p></body></html>"
        );
        let sheet = format!("b{{font-weight:normal;-epub-text-emphasis-color:red;{style}}}");
        let sheet = [("OPS/text/a.css", sheet.as_bytes())];
        let (mut book, mut layout) = with_chapter(&chapter, &sheet);
        (layout.width, layout.height) = (300.0, 300.0);
        let mut chapter = book.chapter(0, &layout).unwrap();
        let letter = chapter.bounds(3..6)[0];
        let image = chapter.draw(0.0, 300.0).unwrap();
        let mut places = Vec::new();
        for y in 0..image.height() {
            for x in 0..image.width() {
                if pixel(&image, x, y) == RED {
                    places.push((x as f32, y as f32));
                }
            }
        }
        (places, letter)
    };
    let dot = "-epub-text-emphasis-style:filled circle";
    let (places, letter) = look("", dot, "\u{4e8c}");
    assert!(places.len() > 80);
    let is_over = |&(x, y): &(f32, f32)| {
        (letter.left..letter.right).contains(&x) && y < f32::midpoint(letter.top, letter.bottom)
    };
    assert!(places.iter().all(is_over));
    // Each letter has one, but not the signs of the text nor the spaces.
    let one = places.len();
    let (places, _) = look("", dot, "\u{4e8c} \u{4e09}\u{3002}");
    assert!(places.len().abs_diff(one * 2) < 20);
    assert!(look("", "", "\u{4e8c}").0.is_empty());
    assert!(
        look("", "-epub-text-emphasis-style:none", "\u{4e8c}")
            .0
            .is_empty()
    );
    let under = format!("{dot};-epub-text-emphasis-position:under right");
    let (places, letter) = look("", &under, "\u{4e8c}");
    let middle = f32::midpoint(letter.top, letter.bottom);
    assert!(!places.is_empty() && places.iter().all(|&(_, y)| y > middle));
    // At the right of vertical text.
    let vertical = "html{-epub-writing-mode:vertical-rl}";
    let (places, letter) = look(vertical, dot, "\u{4e8c}");
    let middle = f32::midpoint(letter.left, letter.right);
    assert!(!places.is_empty() && places.iter().all(|&(x, _)| x > middle));
}

/// A chapter with its style, in a page of 300 pixels without space around the text.
fn table_chapter(style: &str, body: &str) -> minji::EpubChapter {
    let chapter = format!(
        "<html><head><style>body{{font:20px/1 serif}}table{{border-spacing:0}}\
         td{{padding:0}}{style}</style></head><body>{body}</body></html>"
    );
    let (mut book, mut layout) = with_chapter(&chapter, &[]);
    (layout.width, layout.height) = (300.0, 300.0);
    book.chapter(0, &layout).unwrap()
}

#[test]
fn shows_the_titles_of_tables() {
    let place = |chapter: &minji::EpubChapter, word: &str| {
        let range = chapter.find(word).remove(0);
        chapter.bounds(range)[0]
    };
    for (side, is_above) in [("top", true), ("bottom", false)] {
        let mut chapter = table_chapter(
            &format!("p{{margin:10px 0}}table{{margin:30px 0}}caption{{caption-side:{side}}}"),
            "<p>before</p><table id='t'><caption>title</caption><tr><td>a wide cell</td></tr>\
             </table><p>after</p>",
        );
        for width in [300.0, 200.0] {
            let mut layout = chapter.layout().clone();
            layout.width = width;
            chapter.set_layout(&layout).unwrap();
            let [before, title, cell, after] =
                ["before", "title", "cell", "after"].map(|word| place(&chapter, word));
            let (first, second) = if is_above {
                (title, cell)
            } else {
                (cell, title)
            };
            // The space of the paragraphs is part of the one of the table.
            assert!((first.top - before.top - 50.0).abs() < 2.0);
            assert!((second.top - first.top - 20.0).abs() < 2.0);
            assert!((after.top - second.top - 50.0).abs() < 2.0);
            let top = chapter.part_top("t").unwrap();
            // The letters are higher than their line.
            assert!((top - first.top).abs() < 5.0);
        }
    }
}

#[test]
fn keeps_the_title_in_the_page_of_its_table() {
    let row = "<tr><td>row</td></tr>";
    let filler = "<p style='margin:0'>line</p>".repeat(12);
    let chapter = table_chapter(
        "",
        &format!(
            "{filler}<table><caption>title</caption>{}</table>",
            row.repeat(4)
        ),
    );
    let title = chapter.text_page(chapter.find("title")[0].start);
    assert_eq!(title, chapter.text_page(chapter.find("row")[0].start));
    let chapter = table_chapter(
        "table{page-break-before:always}",
        &format!("<p>one</p><table><caption>title</caption>{row}</table>"),
    );
    let page = |word| chapter.text_page(chapter.find(word)[0].start);
    assert_eq!([page("one"), page("title"), page("row")], [0, 1, 1]);
}

#[test]
fn draws_the_borders_that_cells_share() {
    let count = |chapter: &mut minji::EpubChapter, area: minji::Rect| {
        let image = chapter.draw(0.0, 300.0).unwrap();
        let mut count = 0;
        for y in area.top as u32..area.bottom as u32 {
            for x in area.left as u32..area.right as u32 {
                count += usize::from(pixel(&image, x, y) == RED);
            }
        }
        count
    };
    let shared = "table{border-collapse:collapse}td{width:50px;height:30px}";
    let all = minji::Rect {
        left: 0.0,
        top: 0.0,
        right: 300.0,
        bottom: 300.0,
    };
    // The line between two rows does not go through a cell of both.
    let mut chapter = table_chapter(
        &format!("{shared}td{{border:2px solid red}}"),
        "<table><tr><td rowspan='9'>a</td><td>b</td></tr><tr><td>c</td></tr></table>",
    );
    let letter = |word: &str| chapter.bounds(chapter.find(word)[0].clone())[0];
    let [a, b, c] = ["a", "b", "c"].map(letter);
    let line = |from: minji::Rect| minji::Rect {
        top: f32::midpoint(b.top, b.bottom),
        bottom: f32::midpoint(c.top, c.bottom),
        ..from
    };
    assert!(c.left > a.right && c.left == b.left);
    assert_eq!(count(&mut chapter, line(a)), 0);
    assert!(count(&mut chapter, line(b)) >= 2 * 6);
    // Those of the table are drawn once, even if its cells have none.
    let mut chapter = table_chapter(
        &format!("{shared}table{{border:2px solid red;margin:10px}}"),
        "<table><tr><td>a</td><td>b</td></tr></table>",
    );
    let lines = 2 * (2 * 100 + 2 * 30);
    assert!(count(&mut chapter, all).abs_diff(lines) < 30);
    // Hidden ones are over the others.
    let mut chapter = table_chapter(
        &format!("{shared}table{{border:2px solid red}}td{{border-style:hidden}}"),
        "<table><tr><td>a</td><td>b</td></tr></table>",
    );
    assert_eq!(count(&mut chapter, all), 0);
}

#[test]
fn gives_the_columns_their_part_of_the_table() {
    let left = |table: &str, style: &str| {
        let chapter = table_chapter(style, table);
        let letter = |word: &str| chapter.bounds(chapter.find(word)[0].clone())[0].left;
        letter("b") - letter("a")
    };
    let table = "<table width='200'><tr><td width='20%'>a</td><td>b</td></tr></table>";
    assert!((left(table, "") - 40.0).abs() < 2.0);
    // The width of a cell of two columns is not that of the first one.
    let table = "<table><tr><td colspan='2' width='200'>c</td></tr>\
                 <tr><td>a</td><td>b</td></tr></table>";
    assert!(left(table, "") < 120.0);
    // The space between the lines of the cells comes from the `border` of the table.
    let table = "<table border='1'><tr><td>a</td><td>b</td></tr></table>";
    let plain = table.replace("border='1'", "border='0'");
    assert!((left(table, "") - left(&plain, "") - 2.0).abs() < 0.6);
    assert!((left(table, "td{border:0}") - left(&plain, "")).abs() < 0.6);
    // Too many columns.
    let table = "<table><tr><td colspan='65535' rowspan='65535'>a</td>\
                 <td colspan='0'>b</td></tr></table>";
    left(table, "");
}

#[test]
fn makes_small_capitals() {
    let chapter = table_chapter(
        "b{font-weight:normal;font-variant:small-caps}",
        // Apart, since some fonts put a space closer to the letter before it.
        "<p>AA</p>\n<p><b>AA</b></p>\n<p><b>aa</b></p>\n<p>aa</p>",
    );
    assert_eq!(chapter.text().trim(), "AA\nAA\naa\naa");
    let places = chapter.find("aa");
    let width = |at: usize| {
        let bounds = chapter.bounds(places[at].clone())[0];
        bounds.right - bounds.left
    };
    assert!((width(1) - width(0)).abs() < 0.1);
    // Those of the font, or the large ones with less size.
    assert!(width(2) < width(0) * 0.95 && width(2) != width(3));
    // A word is still one.
    let chapter = table_chapter("", "<p style='font-variant:small-caps'>Chapter</p>");
    let bounds = chapter.bounds(0..7);
    let middle = f32::midpoint(bounds[0].top, bounds[0].bottom);
    assert_eq!(chapter.word_at(bounds[0].left + 1.0, middle), Some(0..7));
}

#[test]
fn moves_tabs_to_their_stops() {
    let chapter = table_chapter("", "<pre>a\tb\n12345\tc\n\td</pre>");
    assert!(chapter.text().contains("a\tb\n12345\tc"));
    let left = |word: &str| chapter.bounds(chapter.find(word)[0].clone())[0].left;
    let [b, c, d] = ["b", "c", "d"].map(left);
    assert!((b - c).abs() < 0.5 && (c - d).abs() < 0.5);
    assert!(b > 4.0 * left("2"));
}

#[test]
fn adds_the_text_of_the_styles() {
    let left = |style: &str, body: &str| {
        let chapter = table_chapter(style, body);
        // It is not part of the book.
        assert_eq!(chapter.text().trim(), "x");
        chapter.bounds(chapter.find("x")[0].clone())[0].left
    };
    let same = |a: f32, b: f32| assert!((a - b).abs() < 0.1, "{a} {b}");
    let numbers = |start: &str| {
        format!(
            "body{{counter-reset:a {start}}}p{{counter-increment:a}}\
             p:before{{content:counter(a,upper-roman) '. '}}"
        )
    };
    let written = |text: &str| left(&format!("p:before{{content:'{text}'}}"), "<p>x</p>");
    same(left(&numbers("7"), "<p>x</p>"), written("VIII. "));
    same(left(&numbers("0"), "<p>x</p>"), written("I. "));
    // Each language has its own quotes.
    same(left("", "<p><q>x</q></p>"), written("\u{201c}"));
    same(left("", "<p lang='es'><q>x</q></p>"), written("«"));
    // Also inside of other elements of the line.
    let deep = left(
        "b:before{content:'('}b{font-weight:normal}",
        "<p><i style='font-style:normal'><b>x</b></i></p>",
    );
    same(deep, written("("));
}

#[test]
fn makes_letters_bold_without_a_bold_font() {
    // The one of the system has bold letters, but this one only has the dots of lists.
    let ink = |weight: &str| {
        let font = "@font-face{font-family:Own;src:url(own.ttf)}";
        let chapter = format!(
            "<html><head><style>{font}body{{font:{weight} 40px Own}}</style></head>\
             <body><p>\u{2022}\u{2022}\u{2022}</p></body></html>"
        );
        let own = [("OPS/text/own.ttf", blitz_dom::BULLET_FONT)];
        let (mut book, layout) = with_chapter(&chapter, &own);
        let mut chapter = book.chapter(0, &layout).unwrap();
        let image = chapter.draw(0.0, 100.0).unwrap();
        let pixels = image.rgba().as_chunks::<4>().0.iter();
        pixels
            .map(|pixel| 255 - usize::from(pixel[0]))
            .sum::<usize>()
    };
    let (normal, bold) = (ink("400"), ink("700"));
    assert!(normal > 0 && bold > normal * 102 / 100, "{normal} {bold}");
}

#[test]
fn places_what_is_next_to_a_float_after_changes() {
    let left = |start: &str| {
        let chapter = table_chapter(
            "table{margin:auto}",
            &format!(
                "{start}<p style='margin:0'><b style='float:right;width:100px'>f</b></p>\
                      <table><tr><td>cell</td></tr></table>"
            ),
        );
        chapter.bounds(chapter.find("cell")[0].clone())[0].left
    };
    // The tab makes Minji place the chapter twice.
    let (once, twice) = (left("<p>a</p>"), left("<pre>a\tb</pre>"));
    assert!((once - twice).abs() < 1.0, "{once} {twice}");
}
