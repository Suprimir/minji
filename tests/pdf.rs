// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Every document here is made by the test itself.

use std::io::Write;

use minji::{Area, Error, Image, PageText, Pdf, Target};

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const WHITE: [u8; 4] = [255; 4];

/// A red square in the bottom left corner and a blue one in the top right.
const SQUARES: &str = "1 0 0 rg 0 0 50 50 re f 0 0 1 rg 50 150 50 50 re f";

/// A document with these objects after its catalog, which is object 1. The list
/// of pages has to be object 2.
fn document(objects: &[String], trailer: &str) -> Vec<u8> {
    let objects: Vec<_> = objects
        .iter()
        .map(|object| object.clone().into_bytes())
        .collect();
    document_of_bytes(&objects, trailer)
}

fn document_of_bytes(objects: &[Vec<u8>], trailer: &str) -> Vec<u8> {
    let mut file = b"%PDF-1.7\n".to_vec();
    let mut places = Vec::new();
    let catalog = b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
    for (index, object) in [&catalog].into_iter().chain(objects).enumerate() {
        places.push(file.len());
        file.extend(format!("{} 0 obj\n", index + 1).bytes());
        file.extend(object);
        file.extend(b"\nendobj\n");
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
    for scale in [1e30, 700.0] {
        assert!(matches!(pdf.page(0, scale), Err(Error::TooLarge)));
    }
    for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert!(matches!(pdf.page(0, scale), Err(Error::InvalidLayout)));
    }
    let empty = Area {
        x: 0,
        y: 0,
        width: 0,
        height: 5,
    };
    let error = pdf.page_area(0, 1.0, empty).unwrap_err();
    assert!(matches!(error, Error::InvalidLayout));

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

/// Three pages, the second one rotated and the third one with another box, with
/// these annotations in the first page and these additions to the catalog.
fn document_with_links(annotations: &str, catalog: &str, others: &[&str]) -> Pdf {
    let mut objects = vec![
        "<< /Type /Pages /Count 3 /Kids [3 0 R 4 0 R 5 0 R] /MediaBox [0 0 100 200] >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /Annots [{annotations}] >>"),
        "<< /Type /Page /Parent 2 0 R /Rotate 90 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /CropBox [10 20 90 180] >>".to_owned(),
    ];
    objects.extend(others.iter().map(|&object| object.to_owned()));
    let file = document(&objects, "");
    let text = String::from_utf8(file).unwrap();
    // The table of objects is wrong after this, so it also tests the repair.
    let text = text.replacen("/Pages 2 0 R", &format!("/Pages 2 0 R {catalog}"), 1);
    Pdf::new(text.into_bytes()).unwrap()
}

fn link(target: &str) -> String {
    format!("<< /Subtype /Link /Rect [10 150 60 170] {target} >>")
}

/// The page and position where the only link of the first page goes.
fn goes_to(target: &str, catalog: &str, others: &[&str]) -> Option<(usize, f32, f32)> {
    let pdf = document_with_links(&link(target), catalog, others);
    let links = pdf.links(0).unwrap();
    assert!(links.len() <= 1);
    links.first().map(|link| match &link.target {
        Target::Place(place) => (place.page, place.x, place.y),
        other => panic!("{other:?}"),
    })
}

#[test]
fn links_go_to_a_place_of_the_document() {
    let go = |target: &str| goes_to(target, "", &[]);
    assert_eq!(go("/Dest [3 0 R /XYZ 20 150 0]"), Some((0, 20.0, 50.0)));
    assert_eq!(
        go("/A << /S /GoTo /D [5 0 R /XYZ 20 150 null] >>"),
        Some((2, 10.0, 30.0))
    );
    assert_eq!(go("/Dest [5 0 R /FitH 100]"), Some((2, 0.0, 80.0)));
    assert_eq!(
        go("/Dest [3 0 R /FitR 20 30 40 50]"),
        Some((0, 20.0, 150.0))
    );
    assert_eq!(go("/Dest [3 0 R /Fit]"), Some((0, 0.0, 0.0)));
    assert_eq!(go("/Dest [3 0 R]"), Some((0, 0.0, 0.0)));
    assert_eq!(go("/Dest [1 /Fit]"), Some((1, 0.0, 0.0)));
    // In the rotated page, going up is going to the right.
    assert_eq!(go("/Dest [4 0 R /XYZ 20 150 0]"), Some((1, 150.0, 20.0)));
    // Out of the page it stays at its edge.
    assert_eq!(go("/Dest [3 0 R /XYZ -5 9999 0]"), Some((0, 0.0, 0.0)));
    for nowhere in [
        "/Dest [9 0 R /Fit]",
        "/Dest [7 /Fit]",
        "/Dest [-1 /Fit]",
        "/Dest []",
        "/Dest (x)",
        "",
    ] {
        assert_eq!(go(nowhere), None, "{nowhere}");
    }
}

#[test]
fn links_can_use_names() {
    let old = "/Dests << /one [4 0 R /Fit] /two << /D [5 0 R /Fit] >> >>";
    assert_eq!(goes_to("/Dest /one", old, &[]), Some((1, 0.0, 0.0)));
    assert_eq!(goes_to("/Dest /two", old, &[]), Some((2, 0.0, 0.0)));
    // The second branch goes back to the start of the tree.
    let tree = [
        "<< /Kids [7 0 R 8 0 R] >>",
        "<< /Names [(a) [4 0 R /Fit] (b) << /D [5 0 R /Fit] >>] >>",
        "<< /Kids [6 0 R] /Names [(c) 9 0 R (cut)] >>",
        "[3 0 R /Fit]",
    ];
    let go = |name: &str| {
        let target = format!("/A << /S /GoTo /D ({name}) >>");
        goes_to(&target, "/Names << /Dests 6 0 R >>", &tree).map(|place| place.0)
    };
    assert_eq!(go("a"), Some(1));
    assert_eq!(go("b"), Some(2));
    assert_eq!(go("c"), Some(0));
    assert_eq!(go("cut"), None);
}

#[test]
fn links_only_give_safe_addresses() {
    let address = |action: &str| {
        let links = document_with_links(&link(&format!("/A << {action} >>")), "", &[]).links(0);
        links.unwrap().pop().map(|link| link.target)
    };
    for good in [
        "https://example.com/a?b=1",
        "HTTP://example.com",
        "mailto:a@example.com",
    ] {
        let expected = Target::Address(good.to_owned());
        assert_eq!(address(&format!("/S /URI /URI ({good})")), Some(expected));
    }
    for bad in [
        "/S /URI /URI (file:///etc/passwd)",
        "/S /URI /URI (javascript:alert\\(1\\))",
        "/S /URI /URI (https://example.com/\\n--option)",
        "/S /URI /URI (example.com)",
        "/S /Launch /F (program)",
        "/S /JavaScript /JS (app.alert\\(1\\))",
        "/S /GoToR /F (other.pdf) /D [0 /Fit]",
    ] {
        assert_eq!(address(bad), None, "{bad}");
    }
}

#[test]
fn links_know_their_place() {
    let areas = |link: &str| {
        let links = document_with_links(link, "", &[]).links(0).unwrap();
        let areas = links.into_iter().flat_map(|link| link.areas);
        areas
            .map(|area| [area.left, area.top, area.right, area.bottom])
            .collect::<Vec<_>>()
    };
    let go = "/Dest [3 0 R /Fit]";
    assert_eq!(areas(&link(go)), [[10.0, 30.0, 60.0, 50.0]]);
    // Two lines.
    let lines = "/QuadPoints [30 170 60 170 30 160 60 160 10 160 40 160 10 150 40 150]";
    assert_eq!(
        areas(&link(&format!("{go} {lines}"))),
        [[30.0, 30.0, 60.0, 40.0], [10.0, 40.0, 40.0, 50.0]]
    );
    // Lines out of the link are wrong, so they do not count.
    assert_eq!(
        areas(&link(&format!("{go} /QuadPoints [0 0 9 0 0 9 9 9]"))),
        [[10.0, 30.0, 60.0, 50.0]]
    );
    assert!(areas(&link(&format!("{go} /F 2"))).is_empty());
    assert!(areas(&format!("<< /Subtype /Link {go} >>")).is_empty());
    assert!(
        areas(&format!(
            "<< /Subtype /Link /Rect [500 500 600 600] {go} >>"
        ))
        .is_empty()
    );
    assert!(areas(&format!("<< /Subtype /Text /Rect [10 150 60 170] {go} >>")).is_empty());
}

#[test]
fn reads_the_contents() {
    let headings = [
        "<< /First 7 0 R /Last 9 0 R >>",
        "<< /Title (One) /Dest [3 0 R /Fit] /First 8 0 R /Next 9 0 R >>",
        "<< /Title <FEFF00C10062> /A << /S /GoTo /D [5 0 R /FitH 100] >> /Next 8 0 R >>",
        "<< /Title (Last) /A << /S /URI /URI (https://example.com) >> /Next 7 0 R >>",
    ];
    let pdf = document_with_links("", "/Outlines 6 0 R", &headings);
    let contents = pdf.contents().unwrap();
    let contents: Vec<_> = contents
        .iter()
        .map(|heading| {
            (
                heading.title.as_str(),
                heading.level,
                heading.place.map(|place| place.page),
            )
        })
        .collect();
    assert_eq!(
        contents,
        [("One", 0, Some(0)), ("Áb", 1, Some(2)), ("Last", 0, None)]
    );

    let pdf = Pdf::new(one_page(SQUARES, "")).unwrap();
    assert!(pdf.contents().unwrap().is_empty());
    assert!(pdf.links(0).unwrap().is_empty());
    assert!(matches!(pdf.links(1), Err(Error::PageNotFound)));
}

/// The squares and a title, encrypted with the password "secret". The numbers
/// come from the algorithms of ISO 32000-1, 7.6.
fn protected() -> Vec<u8> {
    let content = "755d1e823d4da502b62de59ef2c380d4ca943f73f387f35fe4cb24e6939f8fe5f33e09258c8da9d34863ba08750b7e82eddd";
    let content = (0..content.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&content[at..at + 2], 16).unwrap());
    let mut page = b"<< /Length 50 >>\nstream\n".to_vec();
    page.extend(content);
    page.extend(b"\nendstream");
    let objects = [
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 100 200] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_vec(),
        page,
        b"<< /Filter /Standard /V 2 /R 3 /Length 128 /P -4 \
          /O <0db5855fc5326569e765906caf64e4429a4c20d6e996fdef963e9b5080f9e083> \
          /U <371c1e2fc673ee0ea5f5dc8a4d3bf25200000000000000000000000000000000> >>"
            .to_vec(),
        b"<< /Title <e29ba2913b286c9b3b7dd2ef> >>".to_vec(),
    ];
    let id = "<30313233343536373839616263646566>";
    document_of_bytes(
        &objects,
        &format!("/Encrypt 5 0 R /Info 6 0 R /ID [{id} {id}]"),
    )
}

#[test]
fn opens_a_protected_document_only_with_its_password() {
    let open = |password| Pdf::with_password(protected(), password);
    assert!(matches!(Pdf::new(protected()), Err(Error::Encrypted)));
    assert!(matches!(open("Secret"), Err(Error::Encrypted)));
    let pdf = open("secret").unwrap();
    assert_eq!(pdf.info().title.as_deref(), Some("Secret title"));
    let image = pdf.page(0, 1.0).unwrap();
    assert_eq!(pixel(&image, 0, 199), RED);
    assert_eq!(pixel(&image, 99, 0), BLUE);
}

fn compress(content: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(content).unwrap();
    encoder.finish().unwrap()
}

/// One page of 100 by 200 points with these resources and objects from the
/// number 5 on.
fn page_with(content: &str, resources: &str, others: &[String]) -> Pdf {
    let mut objects = vec![
        "<< /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 100 200] >>".to_owned(),
        format!("<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << {resources} >> >>"),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ),
    ];
    objects.extend_from_slice(others);
    Pdf::new(document(&objects, "")).unwrap()
}

fn stream(dict: &str, content: &str) -> String {
    format!(
        "<< {dict} /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    )
}

#[test]
fn stops_before_drawing_something_huge() {
    for content in [
        // A broken number that enlarges all that follows.
        "1e0 0 0 1 0 0 cm 99999999 0 0 99999999 0 0 cm 99999 0 0 99999 0 0 cm 0 0 m 1 1 2 3 4 0 c S",
        "0 0 m 90000000000000 9000000000000 -8000000000000 7000000000000 30 30 c f",
        "[0.2 0.2] 0 d 0 0 m 1000000000 1000000000 l S",
    ] {
        let pdf = page_with(content, "", &[]);
        assert!(
            matches!(pdf.page(0, 1.0), Err(Error::TooLarge)),
            "{content}"
        );
        assert!(pdf.text(0).is_ok());
    }
    // Large numbers are fine if what they draw is not.
    for content in [
        "0.0000001 0 0 0.0000001 0 0 cm 1 0 0 rg 0 0 1000000000 2000000000 re f",
        "1 0 0 rg -9999999 -9999999 99999999 99999999 re f",
        "1 0 0 rg 0 0 100 200 re f [3 2] 0 d 0 0 1 RG 20 20 m 50 60 70 80 90 20 c S",
    ] {
        let image = page_with(content, "", &[]).page(0, 1.0).unwrap();
        assert_eq!(pixel(&image, 5, 5), RED, "{content}");
    }
}

#[test]
fn stops_before_what_multiplies_without_end() {
    // Each drawing has ten times the one before.
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 100 200]";
    let mut forms = vec![stream(form, SQUARES)];
    for number in 5..14 {
        let inner = format!("{form} /Resources << /XObject << /F {number} 0 R >> >>");
        forms.push(stream(&inner, &"/F Do ".repeat(10)));
    }
    let pdf = page_with("/F Do", "/XObject << /F 14 0 R >>", &forms);
    assert!(matches!(pdf.page(0, 1.0), Err(Error::TooLarge)));
    assert!(matches!(pdf.text(0), Err(Error::TooLarge)));
    // Only two levels are fine.
    let pdf = page_with("/F Do", "/XObject << /F 7 0 R >>", &forms);
    assert_eq!(pixel(&pdf.page(0, 1.0).unwrap(), 0, 199), RED);

    // A letter that writes itself.
    let font = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 9 9] /FontMatrix [0.1 0 0 0.1 0 0] \
        /CharProcs << /a 6 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 \
        /LastChar 97 /Widths [6] >>";
    let letter = stream("", "6 0 0 0 9 9 d1 BT /F 1 Tf (aaaa) Tj ET");
    let content = "BT /F 40 Tf 10 100 Td (aa) Tj ET";
    let pdf = page_with(content, "/Font << /F 5 0 R >>", &[font.to_owned(), letter]);
    assert!(matches!(pdf.page(0, 1.0), Err(Error::TooLarge)));
    let letter = stream("", "6 0 0 0 9 9 d1 0 0 9 9 re f");
    let pdf = page_with(content, "/Font << /F 5 0 R >>", &[font.to_owned(), letter]);
    assert_eq!(pixel(&pdf.page(0, 1.0).unwrap(), 12, 95), [0, 0, 0, 255]);
}

#[test]
fn stops_before_decompressing_too_much() {
    // 600 MB of spaces, compressed twice to fit in some kilobytes.
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    for _ in 0..600 {
        encoder.write_all(&[b' '; 1 << 20]).unwrap();
    }
    let content = compress(&encoder.finish().unwrap());
    assert!(content.len() < 1 << 20);
    // Without a table of objects, which hayro repairs.
    let mut file = b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
        2 0 obj << /Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 9 9] >> endobj\n\
        3 0 obj << /Type /Page /Parent 2 0 R /Contents 4 0 R >> endobj\n"
        .to_vec();
    file.extend(
        format!(
            "4 0 obj << /Filter [/FlateDecode /FlateDecode] /Length {} >>\nstream\n",
            content.len()
        )
        .bytes(),
    );
    file.extend(&content);
    file.extend(b"\nendstream endobj\ntrailer << /Root 1 0 R >>\n");
    let pdf = Pdf::new(file).unwrap();
    assert!(matches!(pdf.page(0, 1.0), Err(Error::TooLarge)));
    assert!(matches!(pdf.text(0), Err(Error::TooLarge)));

    let image = "/Type /XObject /Subtype /Image /ColorSpace /DeviceGray /BitsPerComponent 1";
    let image = stream(&format!("{image} /Width 60000 /Height 60000"), "x");
    let pdf = page_with(
        "100 0 0 200 0 0 cm /I Do",
        "/XObject << /I 5 0 R >>",
        &[image],
    );
    assert!(matches!(pdf.page(0, 1.0), Err(Error::TooLarge)));
}
