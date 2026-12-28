// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What programs that use Minji count on, whatever the file is.

use std::{
    fs::File,
    io::{BufReader, Cursor, Write},
};

use minji::{Area, Comic, ComicPage, Epub, EpubLayout, EpubMark, Error, Image, PageText, Pdf};
use zip::{ZipWriter, write::SimpleFileOptions};

/// Numbers that make no sense as a place or a size.
const ODD: [f32; 5] = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1e30, 1e30];

fn book() -> Epub<Cursor<Vec<u8>>> {
    let files = [
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#,
        ),
        (
            "book.opf",
            r#"<package><manifest><item id="a" href="a.html"/></manifest>
               <spine><itemref idref="a"/></spine></package>"#,
        ),
        (
            "a.html",
            "<html><body><p>Añil ñandú</p><p>日本 words</p></body></html>",
        ),
    ];
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in files {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    Epub::new(zip.finish().unwrap()).unwrap()
}

fn document() -> Pdf {
    let stream = "BT /F 20 Tf 20 100 Td (Two words) Tj ET";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
         /Resources << /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>"
            .to_owned(),
        format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ),
    ];
    let mut file = "%PDF-1.7\n".to_owned();
    for (number, object) in objects.iter().enumerate() {
        file += &format!("{} 0 obj\n{object}\nendobj\n", number + 1);
    }
    file += "trailer << /Root 1 0 R /Size 5 >>\n%%EOF";
    Pdf::new(file.into_bytes()).unwrap()
}

#[test]
fn can_go_to_other_threads() {
    fn moves<T: Send + 'static>() {}
    fn is_shared<T: Send + Sync + 'static>() {}
    is_shared::<Pdf>();
    is_shared::<PageText>();
    is_shared::<ComicPage>();
    is_shared::<Image>();
    is_shared::<Error>();
    moves::<Epub<BufReader<File>>>();
    moves::<Comic<BufReader<File>>>();
}

#[test]
#[allow(clippy::reversed_empty_ranges)]
fn places_that_do_not_exist_do_not_panic_in_a_book() {
    let mut book = book();
    assert!(book.link(usize::MAX, "a.html").is_none());
    let error = book.chapter(1, &EpubLayout::default()).unwrap_err();
    assert!(matches!(error, Error::PageNotFound));

    let mut chapter = book.chapter(0, &EpubLayout::default()).unwrap();
    let size = chapter.text().len();
    assert_eq!(chapter.copy(0..usize::MAX), chapter.copy(0..size));
    let cut = chapter.text().find('ñ').unwrap() + 1;
    for range in [size..size + 9, 9..3, cut..size, 0..usize::MAX] {
        chapter.copy(range.clone());
        chapter.bounds(range.clone());
        chapter.set_marks(&[EpubMark {
            range,
            paper: [0; 3],
            ink: [255; 3],
        }]);
        chapter.draw_page(0).unwrap();
    }
    for at in [cut, size + 1, usize::MAX] {
        chapter.utf16_at(at);
        chapter.byte_at(at);
        chapter.text_top(at);
        chapter.text_page(at);
    }
    for odd in ODD {
        chapter.text_at(odd);
        chapter.page_at(odd);
        chapter.word_at(odd, odd);
        chapter.select((odd, odd), (0.0, odd));
        let _ = chapter.draw(odd, 100.0);
        assert!(chapter.draw(0.0, odd).is_err());
        let layout = EpubLayout {
            width: odd,
            ..EpubLayout::default()
        };
        assert!(chapter.set_layout(&layout).is_err());
    }
    assert!(chapter.draw_page(usize::MAX).is_err());
    assert_eq!(chapter.page_top(usize::MAX), None);
    assert!(chapter.find("").is_empty());
}

#[test]
#[allow(clippy::reversed_empty_ranges)]
fn places_that_do_not_exist_do_not_panic_in_a_document() {
    let document = document();
    let text = document.text(0).unwrap();
    assert_eq!(text.text(), "Two words");
    for range in [9..20, 9..3, 0..usize::MAX] {
        text.bounds(range);
    }
    for odd in ODD {
        text.word_at(odd, odd);
        text.select((odd, odd), (0.0, odd));
        assert!(document.page(0, odd).is_err());
    }
    let far = Area {
        x: u32::MAX,
        y: u32::MAX,
        width: 10,
        height: 10,
    };
    let _ = document.page_area(0, 1.0, far);
    let empty = Area { width: 0, ..far };
    let error = document.page_area(0, 1.0, empty).unwrap_err();
    assert!(matches!(error, Error::InvalidLayout));
    assert!(matches!(
        document.page(usize::MAX, 1.0),
        Err(Error::PageNotFound)
    ));
}
