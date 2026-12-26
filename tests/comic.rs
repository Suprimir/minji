// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Every comic here is made by the test itself.

use std::io::{Cursor, Write};

use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use minji::{Comic, Error};
use zip::{ZipWriter, write::SimpleFileOptions};

/// A small picture, different for each `seed`. Its 256 colors fit in a GIF.
fn picture(seed: u8) -> RgbaImage {
    RgbaImage::from_fn(16, 16, |x, y| {
        Rgba([seed.wrapping_mul(40), (x * 15) as u8, (y * 15) as u8, 255])
    })
}

fn encode(picture: &RgbaImage, format: ImageFormat) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    let image = DynamicImage::ImageRgba8(picture.clone());
    if format == ImageFormat::Jpeg {
        image.to_rgb8().write_to(&mut bytes, format).unwrap();
    } else {
        image.write_to(&mut bytes, format).unwrap();
    }
    bytes.into_inner()
}

fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in files {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn open(bytes: Vec<u8>) -> Result<Comic<Cursor<Vec<u8>>>, Error> {
    Comic::new(Cursor::new(bytes))
}

#[test]
fn draws_every_format_in_order() {
    let pictures: Vec<_> = (0..4).map(picture).collect();
    let png = encode(&pictures[0], ImageFormat::Png);
    let webp = encode(&pictures[1], ImageFormat::WebP);
    let gif = encode(&pictures[2], ImageFormat::Gif);
    let jpeg = encode(&pictures[3], ImageFormat::Jpeg);
    let mut comic = open(archive(&[
        ("10.jpg", &jpeg),
        ("3.GIF", &gif),
        ("2.webp", &webp),
        ("1.png", &png),
        (".hidden.png", b"no"),
        ("__MACOSX/1.png", b"no"),
        ("notes.txt", b"no"),
        (
            "ComicInfo.xml",
            b"<ComicInfo><Title>Mine</Title></ComicInfo>",
        ),
    ]))
    .unwrap();

    assert_eq!(comic.info().title.as_deref(), Some("Mine"));
    let names: Vec<_> = (0..comic.page_count())
        .map(|page| comic.page_name(page).unwrap().to_owned())
        .collect();
    assert_eq!(names, ["1.png", "2.webp", "3.GIF", "10.jpg"]);
    for (index, picture) in pictures.iter().enumerate() {
        let page = comic.page(index).unwrap();
        assert_eq!((page.width(), page.height()), picture.dimensions());
        // Only JPEG changes the colors a little.
        let tolerance = [0, 0, 0, 12][index];
        for (drawn, original) in page.rgba().iter().zip(picture.as_raw()) {
            assert!(drawn.abs_diff(*original) <= tolerance, "page {index}");
        }
    }
    assert!(matches!(comic.page(4), Err(Error::PageNotFound)));
}

#[test]
fn recognizes_a_picture_with_the_wrong_extension() {
    let png = encode(&picture(1), ImageFormat::Png);
    let page = open(archive(&[("1.jpg", &png)])).unwrap().page(0).unwrap();
    assert_eq!(page.rgba(), picture(1).as_raw());
}

#[test]
fn saves_a_page_without_changing_it() {
    let png = encode(&picture(1), ImageFormat::Png);
    let page = open(archive(&[("1.png", &png)])).unwrap().page(0).unwrap();
    let mut saved = Vec::new();
    page.write_png(&mut saved).unwrap();
    let saved = image::load_from_memory(&saved).unwrap().into_rgba8();
    assert_eq!(saved, picture(1));
}

#[test]
fn a_bad_page_does_not_hide_the_others() {
    let png = encode(&picture(1), ImageFormat::Png);
    let mut comic = open(archive(&[("1.png", b"broken"), ("2.png", &png)])).unwrap();
    assert!(matches!(comic.page(0), Err(Error::Damaged(_))));
    assert!(comic.page(1).is_ok());
}

#[test]
fn rejects_files_that_are_not_comics() {
    assert!(matches!(open(Vec::new()), Err(Error::Damaged(_))));
    assert!(matches!(
        open(b"PK\x03\x04".to_vec()),
        Err(Error::Damaged(_))
    ));
    let text = archive(&[("notes.txt", b"hello")]);
    assert!(matches!(open(text), Err(Error::NoPages)));
}

#[test]
fn limits_the_size_of_a_page() {
    // Zeros compress a thousand times: a small file that would fill memory.
    let bomb = archive(&[("1.png", &vec![0; (64 << 20) + 1])]);
    assert!(bomb.len() < 1 << 20);
    assert!(matches!(open(bomb).unwrap().page(0), Err(Error::TooLarge)));

    // A GIF header that claims 65535x65535 pixels.
    let gif = b"GIF89a\xff\xff\xff\xff\x00\x00\x00,\x00\x00\x00\x00\xff\xff\xff\xff\x00\x02\x00;";
    // A lossless WebP header that claims 16384x16384 pixels.
    let webp = b"RIFF\x12\x00\x00\x00WEBPVP8L\x05\x00\x00\x00\x2f\xff\xff\xff\x0f\x00";
    let mut comic = open(archive(&[("1.gif", gif), ("2.webp", webp)])).unwrap();
    assert!(matches!(comic.page(0), Err(Error::TooLarge)));
    assert!(matches!(comic.page(1), Err(Error::TooLarge)));
}

/// Changes and cuts files in many ways; any result is fine except a panic.
#[test]
fn never_panics_with_damaged_files() {
    let mut state = 1_u32;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as usize % below
    };
    for format in [
        ImageFormat::Png,
        ImageFormat::Jpeg,
        ImageFormat::WebP,
        ImageFormat::Gif,
    ] {
        let page = encode(&picture(1), format);
        let whole = archive(&[("1.png", &page), ("ComicInfo.xml", b"<ComicInfo/>")]);
        for round in 0..500 {
            // Damage either the archive or, so it passes the CRC, the picture.
            let mut bytes = if round % 2 == 0 { &whole } else { &page }.clone();
            for _ in 0..=random(4) {
                let position = random(bytes.len());
                bytes[position] = random(256) as u8;
            }
            if random(4) == 0 {
                bytes.truncate(random(bytes.len()));
            }
            if round % 2 != 0 {
                bytes = archive(&[("1.png", &bytes)]);
            }
            if let Ok(mut comic) = open(bytes) {
                let _ = comic.page(0);
            }
        }
    }
}
