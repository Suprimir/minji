// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Every document here is made by the test itself.

use minji::{Area, Error, Image, PageText, Pdf};

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const WHITE: [u8; 4] = [255; 4];

/// A red square in the bottom left corner and a blue one in the top right.
const SQUARES: &str = "1 0 0 rg 0 0 50 50 re f 0 0 1 rg 50 150 50 50 re f";

/// A document with these objects after its catalog, which is object 1. The list
/// of pages has to be object 2.
fn document(objects: &[String], trailer: &str) -> Vec<u8> {
    let mut file = b"%PDF-1.7\n".to_vec();
    let mut places = Vec::new();
    let catalog = "<< /Type /Catalog /Pages 2 0 R >>".to_owned();
    for (index, object) in [&catalog].into_iter().chain(objects).enumerate() {
        places.push(file.len());
        file.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).bytes());
    }
    let table = file.len();
    let size = places.len() + 1;
    file.extend(format!("xref\n0 {size}\n0000000000 65535 f \n").bytes());
    for place in places {
        file.extend(format!("{place:010} 00000 n \n").bytes());
    }
    let end =
        format!("trailer << /Size {size} /Root 1 0 R {trailer} >>\nstartxref\n{table}\n%%EOF\n");
    file.extend(end.bytes());
    file
}

/// A document with one page of 100 by 200 points, unless `extra` changes it.
fn one_page(content: &str, extra: &str) -> Vec<u8> {
    document(
        &[
            "<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 100 200] >>".to_owned(),
            format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R {extra} >>"),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
        ],
        "",
    )
}

fn pixel(image: &Image, x: u32, y: u32) -> [u8; 4] {
    let start = (y * image.width() + x) as usize * 4;
    image.rgba()[start..start + 4].try_into().unwrap()
}

fn size(image: &Image) -> (u32, u32) {
    (image.width(), image.height())
}

#[test]
fn draws_a_page_at_any_scale() {
    let pdf = Pdf::new(one_page(SQUARES, "")).unwrap();
    assert_eq!(pdf.page_count(), 1);
    assert_eq!(pdf.page_size(0).unwrap(), (100.0, 200.0));
    for scale in [0.5, 1.0, 2.0, 3.3] {
        let image = pdf.page(0, scale).unwrap();
        let (width, height) = size(&image);
        assert_eq!(width, (100.0 * scale).round() as u32);
        assert_eq!(height, (200.0 * scale).round() as u32);
        assert_eq!(pixel(&image, 0, height - 1), RED);
        assert_eq!(pixel(&image, width - 1, 0), BLUE);
        assert_eq!(pixel(&image, 0, 0), WHITE);
    }
}

#[test]
fn follows_the_rotation_and_the_visible_box() {
    let pdf = Pdf::new(one_page(SQUARES, "/Rotate 90")).unwrap();
    assert_eq!(pdf.page_size(0).unwrap(), (200.0, 100.0));
    let image = pdf.page(0, 1.0).unwrap();
    assert_eq!(size(&image), (200, 100));
    assert_eq!(pixel(&image, 0, 0), RED);
    assert_eq!(pixel(&image, 199, 99), BLUE);

    let pdf = Pdf::new(one_page(SQUARES, "/CropBox [40 140 100 200]")).unwrap();
    let image = pdf.page(0, 1.0).unwrap();
    assert_eq!(size(&image), (60, 60));
    assert_eq!(pixel(&image, 59, 0), BLUE);
    assert_eq!(pixel(&image, 0, 59), WHITE);
}

#[test]
fn an_area_is_the_same_as_that_part_of_the_page() {
    let pdf = Pdf::new(one_page(SQUARES, "")).unwrap();
    let whole = pdf.page(0, 2.0).unwrap();
    let area = Area {
        x: 80,
        y: 60,
        width: 50,
        height: 70,
    };
    let part = pdf.page_area(0, 2.0, area).unwrap();
    assert_eq!(size(&part), (50, 70));
    for y in 0..70 {
        for x in 0..50 {
            assert_eq!(pixel(&part, x, y), pixel(&whole, x + 80, y + 60));
        }
    }
    let outside = Area { x: 5000, ..area };
    let outside = pdf.page_area(0, 2.0, outside).unwrap();
    assert!(outside.rgba().iter().all(|&byte| byte == 255));
}

#[test]
fn a_small_area_can_be_seen_very_close() {
    let pdf = Pdf::new(one_page(SQUARES, "")).unwrap();
    let corner = Area {
        x: 0,
        y: 199_900,
        width: 100,
        height: 100,
    };
    assert!(matches!(pdf.page(0, 1000.0), Err(Error::TooLarge)));
    let image = pdf.page_area(0, 1000.0, corner).unwrap();
    assert_eq!(pixel(&image, 50, 50), RED);
}

#[test]
fn reads_the_title_and_author() {
    let mut objects = vec![
        "<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 9 9] >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R >>".to_owned(),
        "<< /Title <FEFF004D0069006E006A00ED> /Author (  A\\nB ) >>".to_owned(),
    ];
    let pdf = Pdf::new(document(&objects, "/Info 4 0 R")).unwrap();
    assert_eq!(pdf.info().title.as_deref(), Some("Minjí"));
    assert_eq!(pdf.info().author.as_deref(), Some("A B"));

    objects[2] = "<< /Title ( ) >>".to_owned();
    let pdf = Pdf::new(document(&objects, "/Info 4 0 R")).unwrap();
    assert_eq!(pdf.info().title, None);
    assert_eq!(pdf.info().author, None);
}

#[test]
fn rejects_what_makes_no_sense() {
    let pdf = Pdf::new(one_page(SQUARES, "")).unwrap();
    assert!(matches!(pdf.page_size(1), Err(Error::PageNotFound)));
    assert!(matches!(pdf.page(1, 1.0), Err(Error::PageNotFound)));
    for scale in [f32::INFINITY, 1e30, 700.0] {
        assert!(matches!(pdf.page(0, scale), Err(Error::TooLarge)));
    }
    for scale in [0.0, -1.0, f32::NAN] {
        assert_eq!(size(&pdf.page(0, scale).unwrap()), (1, 1));
    }
    let empty = Area {
        x: 0,
        y: 0,
        width: 0,
        height: 5,
    };
    assert!(pdf.page_area(0, 1.0, empty).unwrap().rgba().is_empty());

    assert!(matches!(Pdf::new(Vec::new()), Err(Error::Damaged(_))));
    assert!(matches!(
        Pdf::new(b"%PDF-1.7\nnothing else".to_vec()),
        Err(Error::Damaged(_) | Error::NoPages)
    ));
}

#[test]
fn pages_with_a_strange_size_do_not_fail() {
    for media in [
        "0 0 0 0",
        "0 0 100 0",
        "100 200 0 0",
        "0 0 1000000000 1000000000",
        "0 0 1 0.0000001",
    ] {
        let pdf = Pdf::new(one_page(SQUARES, &format!("/MediaBox [{media}]"))).unwrap();
        match pdf.page(0, 1.0) {
            Ok(_) | Err(Error::TooLarge) => {}
            Err(error) => panic!("{media}: {error}"),
        }
    }
}

#[test]
fn a_cut_or_changed_file_does_not_panic() {
    let whole = one_page(SQUARES, "");
    for end in 0..whole.len() {
        if let Ok(pdf) = Pdf::new(whole[..end].to_vec()) {
            let _ = pdf.page(0, 1.0);
            let _ = pdf.text(0);
        }
    }
    for index in 0..whole.len() {
        let mut changed = whole.clone();
        changed[index] ^= 0x15;
        if let Ok(pdf) = Pdf::new(changed) {
            let _ = pdf.page(0, 1.0);
            let _ = pdf.text(0);
        }
    }
}

/// Other systems may not have a font for these languages.
#[cfg(target_os = "macos")]
#[test]
fn draws_japanese_without_an_embedded_font() {
    let content = "BT /F 40 Tf 10 100 Td <543E8F29> Tj ET";
    let font = "/Resources << /Font << /F << /Type /Font /Subtype /Type0 \
        /BaseFont /HeiseiMin-W3 /Encoding /UniJIS-UTF16-H /DescendantFonts [<< /Type /Font \
        /Subtype /CIDFontType0 /BaseFont /HeiseiMin-W3 /DW 1000 /CIDSystemInfo \
        << /Registry (Adobe) /Ordering (Japan1) /Supplement 2 >> >>] >> >> >>";
    let image = Pdf::new(one_page(content, font))
        .unwrap()
        .page(0, 1.0)
        .unwrap();
    let dark = image
        .rgba()
        .chunks(4)
        .filter(|pixel| pixel[0] < 128)
        .count();
    assert!(dark > 200, "only {dark} dark pixels");
}

#[test]
fn a_document_can_be_used_from_several_threads() {
    let pdf = Pdf::new(one_page(SQUARES, "")).unwrap();
    let alone = pdf.page(0, 1.0).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| assert!(pdf.page(0, 1.0).unwrap() == alone));
        }
    });
}

/// A page of 400 by 400 points that writes with Helvetica as `/F`.
fn text_page(content: &str) -> PageText {
    let font = "/MediaBox [0 0 400 400] /Resources << /Font << /F << /Type /Font \
        /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> >> >>";
    Pdf::new(one_page(content, font)).unwrap().text(0).unwrap()
}

/// The same with a font whose codes from `a` mean these letters, all half as
/// wide as high.
fn text_page_with(letters: &str, content: &str) -> PageText {
    let mut map = String::from("1 begincodespacerange <00> <ff> endcodespacerange ");
    for (code, letter) in (b'a'..).zip(letters.chars()) {
        map += &format!(
            "1 beginbfchar <{code:02x}> <{:04x}> endbfchar ",
            letter as u32
        );
    }
    let widths = "500 ".repeat(26);
    let file = document(
        &[
            "<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 400 400] >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /Contents 4 0 R \
             /Resources << /Font << /F 5 0 R >> >> >>"
                .to_owned(),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
            format!(
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FirstChar 97 \
                 /LastChar 122 /Widths [{widths}] /ToUnicode 6 0 R >>"
            ),
            format!("<< /Length {} >>\nstream\n{map}\nendstream", map.len()),
        ],
        "",
    );
    Pdf::new(file).unwrap().text(0).unwrap()
}

fn found(page: &PageText, query: &str) -> Vec<String> {
    let ranges = page.find(query).into_iter();
    ranges.map(|range| page.text()[range].to_owned()).collect()
}

#[test]
fn reads_words_and_lines() {
    let page =
        text_page("BT /F 20 Tf 22 TL 50 300 Td (One  two) Tj T* [(thr) 20 (ee) -300 (four)] TJ ET");
    assert_eq!(page.text(), "One two\nthree four");
    let words: Vec<_> = page
        .words()
        .iter()
        .map(|word| &page.text()[word.range.clone()])
        .collect();
    assert_eq!(words, ["One", "two", "three", "four"]);
    let bounds = page.words()[0].bounds;
    assert_eq!(bounds.left, 50.0);
    assert!(bounds.top < 90.0 && bounds.bottom > 100.0, "{bounds:?}");
    assert!((80.0..95.0).contains(&bounds.right), "{bounds:?}");

    let page = Pdf::new(one_page(SQUARES, "")).unwrap().text(0).unwrap();
    assert_eq!(page.text(), "");
    assert!(page.words().is_empty());
    assert!(page.find("a").is_empty());
    assert_eq!(page.select((0.0, 0.0), (50.0, 50.0)), 0..0);
}

#[test]
fn text_with_separated_or_repeated_letters() {
    // Five points between each letter, and more between words.
    let page = text_page("BT /F 20 Tf 5 Tc 50 300 Td (SPACED) Tj 30 -200 Td (TITLE) Tj ET");
    assert_eq!(page.text(), "SPACED\nTITLE");
    // Twice in almost the same place, to look bold.
    let page = text_page("BT /F 20 Tf 50 300 Td (Bold) Tj ET BT /F 20 Tf 50.3 300 Td (Bold) Tj ET");
    assert_eq!(page.text(), "Bold");
    // A small letter must not hide the same one in another size.
    let page = text_page("BT /F 20 Tf 100 200 Td (e) Tj ET BT /F 10 Tf 50 100 Td (e) Tj ET");
    assert_eq!(page.text(), "e\ne");
}

#[test]
fn text_that_is_not_seen() {
    // Invisible, as in scans with recognized text, and outside of the page.
    let page = text_page("BT 3 Tr /F 20 Tf 50 300 Td (hidden) Tj 0 500 Td (outside) Tj ET");
    assert_eq!(page.text(), "hidden");
}

#[test]
fn text_in_any_direction() {
    for (matrix, upright) in [
        ("0 1 -1 0 200 100", false),
        ("-1 0 0 -1 300 200", true),
        ("0.9 0.4 -0.4 0.9 100 100", true),
    ] {
        let page = text_page(&format!("BT /F 20 Tf {matrix} Tm (Some words) Tj ET"));
        assert_eq!(page.text(), "Some words", "{matrix}");
        let bounds = page.words()[1].bounds;
        let wide = bounds.right - bounds.left > bounds.bottom - bounds.top;
        assert_eq!(wide, upright, "{matrix}");
    }
}

#[test]
fn hebrew_reads_from_right_to_left_whichever_way_it_is_saved() {
    // The codes a, b, c, d and e are these letters, and f and g a number.
    let letters = "אבגדה12";
    // "אבג דה 12", saved as it is seen from left to right.
    let seen = "BT /F 20 Tf 100 300 Td (fg) Tj 30 0 Td (ed) Tj 30 0 Td (cba) Tj ET";
    let page = text_page_with(letters, seen);
    assert_eq!(page.text(), "אבג דה 12");
    // The same, but each letter saved as it is read.
    let mut read = String::from("BT /F 20 Tf ");
    for (x, letter) in [(180, 'a'), (170, 'b'), (160, 'c'), (140, 'd'), (130, 'e')] {
        read += &format!("1 0 0 1 {x} 300 Tm ({letter}) Tj ");
    }
    let page = text_page_with(letters, &(read + "1 0 0 1 100 300 Tm (fg) Tj ET"));
    assert_eq!(page.text(), "אבג דה 12");
    // From the middle of the first letter, on the right, to the left.
    let range = page.select((189.0, 95.0), (161.0, 95.0));
    assert_eq!(&page.text()[range], "אבג");
}

#[test]
fn joins_loose_accents_and_separates_joined_letters() {
    // "´" and "ı", as LaTeX did, and the letter "ﬁ".
    let page = text_page_with("´eıaﬁn", "BT /F 20 Tf 50 300 Td [(da) 500 (b)] TJ ET");
    assert_eq!(page.text(), "aé");
    let page = text_page_with("´eıaﬁn", "BT /F 20 Tf 50 300 Td [(a) 500 (c) 0 (ef)] TJ ET");
    assert_eq!(page.text(), "ífin");
    assert_eq!(found(&page, "FIN"), ["fin"]);
    let boxes = page.bounds(page.find("f")[0].clone());
    assert!(
        (boxes[0].right - boxes[0].left - 5.0).abs() < 0.1,
        "{boxes:?}"
    );
}

#[test]
fn uses_the_real_text_when_the_document_gives_it() {
    let page = text_page(
        "BT /F 20 Tf 50 300 Td (a) Tj /Span << /ActualText (xyz) >> BDC (??) Tj EMC (b) Tj ET",
    );
    assert_eq!(page.text(), "axyzb");
}

#[test]
fn finds_text_as_a_person_would() {
    let page = text_page(
        "BT /F 12 Tf 14 TL 50 300 Td (Una CANCI\\323N que com-) Tj T* (ienza en el) Tj \
         T* (a\\361o \\223bien-) Tj T* (hecho\\224) Tj ET",
    );
    assert_eq!(found(&page, "canción"), ["CANCIÓN"]);
    assert_eq!(found(&page, "  cancion   que "), ["CANCIÓN que"]);
    assert_eq!(found(&page, "comienza"), ["com-\nienza"]);
    assert_eq!(found(&page, "el año"), ["el\naño"]);
    assert_eq!(found(&page, "\"bien-hecho\""), ["“bien-\nhecho”"]);
    assert_eq!(found(&page, "en").len(), 3);
    assert!(found(&page, "").is_empty());
    assert!(found(&page, " ").is_empty());
    assert!(found(&page, "nothing").is_empty());
    assert_eq!(page.bounds(page.find("comienza")[0].clone()).len(), 2);
}

#[test]
fn selects_between_two_points() {
    let page = text_page("BT /F 20 Tf 30 TL 50 300 Td (iiii iiii) Tj T* (Second) Tj ET");
    let word = page.word_at(52.0, 95.0).unwrap();
    assert_eq!(word.range, 0..4);
    assert!(page.word_at(300.0, 300.0).is_none());
    // Each "i" is 4.44 points wide.
    let range = page.select((54.0, 95.0), (63.5, 95.0));
    assert_eq!(range, 1..3);
    let backward = page.select((63.5, 95.0), (54.0, 95.0));
    assert_eq!(backward, range);
    let all = page.select((0.0, 95.0), (390.0, 128.0));
    assert_eq!(all, 0..page.text().len());
    let boxes = page.bounds(all);
    assert_eq!(boxes.len(), 2);
    assert_eq!(boxes[0].left, 50.0);
    assert!(page.bounds(3..3).is_empty());
    assert!(page.bounds(500..900).is_empty());
}
