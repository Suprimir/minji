// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Every document here is made by the test itself.

use minji::{Area, Error, Image, Pdf};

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
        }
    }
    for index in 0..whole.len() {
        let mut changed = whole.clone();
        changed[index] ^= 0x15;
        if let Ok(pdf) = Pdf::new(changed) {
            let _ = pdf.page(0, 1.0);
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
