// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Every comic here is made by the test itself.

use std::io::{Cursor, Write};

use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use minji::{Area, Comic, Error};
use rars::{ArchiveVersion, Builder};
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

/// Every kind of RAR that can hold a comic, and how each one is made.
fn rar_kinds() -> impl Iterator<Item = (ArchiveVersion, bool, bool)> {
    use ArchiveVersion::*;
    let versions = [Rar15, Rar20, Rar29, Rar40, Rar50, Rar70];
    let ways = [(false, true), (false, false), (true, false)];
    versions
        .into_iter()
        .flat_map(move |version| ways.map(|(is_solid, is_stored)| (version, is_solid, is_stored)))
}

fn rar(files: &[(&str, &[u8])], kind: (ArchiveVersion, bool, bool)) -> Vec<u8> {
    let (version, is_solid, is_stored) = kind;
    let mut rar = Builder::new(version).solid(is_solid).store(is_stored);
    for (name, bytes) in files {
        rar.add_bytes(name.as_bytes().to_vec(), bytes.to_vec(), None, None)
            .unwrap();
    }
    rar.to_bytes().unwrap()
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

    for (index, file) in [&png, &webp, &gif, &jpeg].into_iter().enumerate() {
        assert_eq!(comic.page_size(index).unwrap(), (16, 16), "page {index}");
        assert_eq!(comic.page_file(index).unwrap(), *file);
    }
    assert!(matches!(comic.page_size(4), Err(Error::PageNotFound)));
}

#[test]
fn says_the_size_of_a_page_without_decoding_it() {
    // A JPEG with a lot of information before its size.
    let jpeg = encode(&picture(1), ImageFormat::Jpeg);
    let note = [&[0xff, 0xfe, 0xff, 0xff][..], &[b'a'; 65533]].concat();
    let long = [&jpeg[..2], &note, &jpeg[2..]].concat();
    // A PNG that has lost its end.
    let mut png = encode(&picture(1), ImageFormat::Png);
    png.truncate(60);
    let gif = b"GIF89a\xff\xff\xff\xff\x00\x00\x00,\x00\x00\x00\x00\xff\xff\xff\xff\x00\x02\x00;";
    let mut comic = open(archive(&[
        ("1.jpg", &long),
        ("2.png", &png),
        ("3.gif", gif),
        ("4.png", b"broken"),
    ]))
    .unwrap();
    assert_eq!(comic.page_size(0).unwrap(), (16, 16));
    assert_eq!(comic.page_size(1).unwrap(), (16, 16));
    assert!(comic.page(1).is_err());
    assert!(matches!(comic.page_size(2), Err(Error::TooLarge)));
    assert!(matches!(comic.page_size(3), Err(Error::Damaged(_))));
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
                let size = comic.page_size(0);
                if let Ok(page) = comic.load(0) {
                    assert_eq!(size.unwrap(), (page.width(), page.height()));
                    let _ = page.draw(7, 9);
                }
            }
        }
    }
}

/// What the page has at the middle of each quarter.
fn quarters(image: &minji::Image) -> [[u8; 4]; 4] {
    let (width, height) = (image.width() as usize, image.height() as usize);
    [(1, 1), (3, 1), (1, 3), (3, 3)].map(|(x, y)| {
        let at = (height * y / 4 * width + width * x / 4) * 4;
        let pixel: [u8; 4] = image.rgba()[at..at + 4].try_into().unwrap();
        // What is not seen can have any color.
        if pixel[3] == 0 { [0; 4] } else { pixel }
    })
}

#[test]
fn draws_a_page_with_another_size() {
    // Each quarter of one color, in every way of keeping them that a PNG has.
    let colors = [
        [255, 0, 0, 255],
        [0, 200, 0, 255],
        [10, 20, 30, 255],
        [250; 4],
    ];
    let seen = [colors[0], colors[1], colors[2], [250, 250, 250, 255]];
    let color = RgbaImage::from_fn(200, 120, |x, y| {
        Rgba(seen[usize::from(x >= 100) + 2 * usize::from(y >= 60)])
    });
    let clear = RgbaImage::from_fn(200, 120, |x, y| {
        // The transparent part is green, which must not be seen at its edge.
        Rgba(if x < 100 && y < 60 {
            [255, 0, 0, 128]
        } else {
            [0, 255, 0, 0]
        })
    });
    let png = |image: DynamicImage| {
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    };
    let color = DynamicImage::ImageRgba8(color);
    let mut comic = open(archive(&[
        ("1.png", &png(color.to_luma8().into())),
        ("2.png", &png(color.to_rgb8().into())),
        ("3.png", &png(color.clone())),
        ("4.png", &png(clear.into())),
    ]))
    .unwrap();
    for (width, height) in [(200, 120), (90, 61), (333, 170)] {
        for number in 0..4 {
            let page = comic.load(number).unwrap();
            assert_eq!((page.width(), page.height()), (200, 120));
            assert_eq!(page.image(), comic.page(number).unwrap());
            let drawn = page.draw(width, height).unwrap();
            assert_eq!((drawn.width(), drawn.height()), (width, height));
            assert_eq!(quarters(&drawn), quarters(&page.image()), "page {number}");
            // Two parts, one beside the other, are the same as the whole.
            let area = |x, width| Area {
                x,
                y: 7,
                width,
                height: 40,
            };
            let left = page.draw_area(width, height, area(0, 37)).unwrap();
            let right = page.draw_area(width, height, area(37, width - 37)).unwrap();
            let row = width as usize * 4;
            for (y, line) in drawn.rgba().chunks(row).skip(7).take(40).enumerate() {
                assert_eq!(&line[..37 * 4], &left.rgba()[y * 37 * 4..][..37 * 4]);
                let rest = row - 37 * 4;
                assert_eq!(&line[37 * 4..], &right.rgba()[y * rest..][..rest]);
            }
        }
        let faint = comic.load(3).unwrap().draw(width, height).unwrap();
        let mut green = faint.rgba().as_chunks::<4>().0.iter();
        assert!(green.all(|pixel| pixel[3] == 0 || pixel[1] < 3));
    }
}

#[test]
fn rejects_sizes_that_make_no_sense() {
    let png = encode(&picture(1), ImageFormat::Png);
    let page = open(archive(&[("1.png", &png)])).unwrap().load(0).unwrap();
    let area = |x, y, width, height| Area {
        x,
        y,
        width,
        height,
    };
    assert!(matches!(page.draw(0, 5), Err(Error::InvalidLayout)));
    for area in [
        area(5, 0, 6, 1),
        area(0, 9, 1, 2),
        area(u32::MAX, 0, 2, 1),
        area(0, 0, 0, 1),
    ] {
        assert!(matches!(
            page.draw_area(10, 10, area),
            Err(Error::InvalidLayout)
        ));
    }
    assert!(matches!(page.draw(8000, 8000), Err(Error::TooLarge)));
    // A small part of something very large is fine.
    let part = page.draw_area(u32::MAX, u32::MAX, area(1 << 31, 1 << 31, 20, 20));
    assert_eq!(part.unwrap().rgba().len(), 1600);
}

#[test]
fn opens_a_rar_like_a_zip() {
    let formats = [
        ImageFormat::Png,
        ImageFormat::WebP,
        ImageFormat::Gif,
        ImageFormat::Jpeg,
    ];
    let pages: Vec<_> = (0..12)
        .map(|number| encode(&picture(number), formats[usize::from(number) % 4]))
        .collect();
    let names: Vec<_> = (0..12).map(|number| format!("tomo/{number}.png")).collect();
    let info = b"<ComicInfo><Title>Mine</Title><Manga>YesAndRightToLeft</Manga></ComicInfo>";
    let mut files: Vec<(&str, &[u8])> = vec![("tomo/ComicInfo.xml", info), (".a.png", b"no")];
    // Not in reading order.
    for page in [3, 11, 0, 7, 1, 10, 2, 9, 4, 8, 5, 6] {
        files.push((&names[page], &pages[page]));
    }
    let mut zip = open(archive(&files)).unwrap();
    for kind in rar_kinds() {
        let mut comic = open(rar(&files, kind)).unwrap();
        assert_eq!(comic.info(), zip.info());
        assert_eq!(comic.page_count(), 12);
        // Forward, back and again: a solid one has to keep what it has passed.
        for page in [0, 1, 11, 5, 2, 0, 11] {
            assert_eq!(comic.page_name(page), zip.page_name(page), "{kind:?}");
            assert_eq!(comic.page_size(page).unwrap(), (16, 16), "{kind:?}");
            assert_eq!(comic.page_file(page).unwrap(), pages[page], "{kind:?}");
            assert_eq!(comic.page(page).unwrap(), zip.page(page).unwrap());
        }
        assert!(matches!(comic.page(12), Err(Error::PageNotFound)));
    }
}

#[test]
fn a_damaged_page_of_a_rar_does_not_hide_the_others() {
    let pages: Vec<_> = (1..4)
        .map(|seed| encode(&picture(seed), ImageFormat::Png))
        .collect();
    let files = [
        ("1.png", &pages[0][..]),
        ("2.png", &pages[1]),
        ("3.png", &pages[2]),
    ];
    for kind in rar_kinds().filter(|kind| kind.2) {
        let mut bytes = rar(&files, kind);
        let place = bytes.windows(pages[1].len()).position(|w| w == pages[1]);
        bytes[place.unwrap() + 50] ^= 1;
        let mut comic = open(bytes).unwrap();
        assert!(comic.page(0).is_ok());
        assert!(matches!(comic.page(1), Err(Error::Damaged(_))), "{kind:?}");
        assert!(comic.page(2).is_ok());
    }
}

#[test]
fn a_large_file_in_a_solid_rar_does_not_hide_the_others() {
    let page = encode(&picture(1), ImageFormat::Png);
    let large = vec![0; (64 << 20) + 1];
    let files = [("1.png", &large[..]), ("2.png", &page)];
    let mut comic = open(rar(&files, (ArchiveVersion::Rar50, true, false))).unwrap();
    assert!(comic.page(1).is_ok());
    assert!(matches!(comic.page(0), Err(Error::TooLarge)));
    assert!(matches!(comic.page_size(0), Err(Error::TooLarge)));
}

#[test]
fn never_panics_with_damaged_rar_files() {
    let mut state = 11_u32;
    let mut random = move |limit: usize| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (state >> 8) as usize % limit
    };
    let page = encode(&picture(1), ImageFormat::Png);
    let text = b"<ComicInfo><Title>Mine Mine Mine Mine</Title></ComicInfo>";
    let files = [
        ("1.png", &page[..]),
        ("ComicInfo.xml", text),
        ("2.png", &page),
    ];
    for kind in rar_kinds() {
        let whole = rar(&files, kind);
        for _ in 0..150 {
            let mut bytes = whole.clone();
            for _ in 0..=random(4) {
                let position = random(bytes.len());
                bytes[position] = random(256) as u8;
            }
            if random(4) == 0 {
                bytes.truncate(random(bytes.len()));
            }
            if let Ok(mut comic) = open(bytes) {
                for page in (0..comic.page_count()).rev() {
                    let _ = comic.page_size(page);
                    let _ = comic.page(page);
                }
            }
        }
    }
}
