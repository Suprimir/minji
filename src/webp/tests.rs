// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::decode;

const MAX_PIXELS: u64 = 1 << 20;

/// A file, its size in pixels and the hash of what libwebp makes of it. The
/// pictures were drawn by a program for these tests.
type Sample = (&'static [u8], u32, u32, u64);

macro_rules! sample {
    ($name:literal, $width:literal, $height:literal, $hash:literal) => {
        (
            include_bytes!(concat!("../../tests/webp/", $name, ".webp")).as_slice(),
            $width,
            $height,
            $hash,
        )
    };
}

const SAMPLES: [Sample; 8] = [
    sample!("lossy", 147, 101, 0x991c_b902_eb2b_e950),
    // Eight parts for the coefficients and strong filters.
    sample!("lossy-low", 147, 101, 0x8f09_14db_6cd8_6c48),
    sample!("lossy-simple", 85, 67, 0x3121_1a88_535d_0653),
    sample!("lossy-alpha", 85, 67, 0xcaee_d091_1e62_c4fd),
    sample!("lossy-tiny", 1, 1, 0xb1d2_7737_641c_5b77),
    sample!("lossless", 147, 101, 0xbb87_3256_f9aa_7023),
    sample!("lossless-fast", 85, 67, 0xd00b_93ab_d0e7_2898),
    sample!("lossless-palette", 61, 43, 0xa828_785a_8661_0565),
];

/// FNV-1a.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    })
}

#[test]
fn gives_the_same_pixels_as_libwebp() {
    for (i, (file, width, height, expected)) in SAMPLES.into_iter().enumerate() {
        let (w, h, rgba) = decode(file, MAX_PIXELS).unwrap();
        assert_eq!((w, h), (width, height), "sample {i}");
        assert_eq!(rgba.len(), width as usize * height as usize * 4);
        assert_eq!(hash(&rgba), expected, "sample {i}");
    }
}

#[test]
fn draws_the_first_frame_of_an_animation() {
    let (file, width, height, _) = SAMPLES[2];
    let image = &file[12..];
    let three = |number: u32| number.to_le_bytes()[..3].to_vec();
    let chunk =
        |name: &[u8], data: &[u8]| [name, &(data.len() as u32).to_le_bytes(), data].concat();
    // At 4,2 of a canvas with ten more pixels on each side.
    let place = [
        three(2),
        three(1),
        three(width - 1),
        three(height - 1),
        vec![0; 4],
    ];
    let header = [vec![2, 0, 0, 0], three(width + 9), three(height + 9)];
    let content = [
        b"WEBP".to_vec(),
        chunk(b"VP8X", &header.concat()),
        chunk(b"ANIM", &[0; 6]),
        chunk(b"ANMF", &[&place.concat(), image].concat()),
    ];
    let animation = chunk(b"RIFF", &content.concat());

    let (_, _, frame) = decode(file, MAX_PIXELS).unwrap();
    let (w, h, canvas) = decode(&animation, MAX_PIXELS).unwrap();
    assert_eq!((w, h), (width + 10, height + 10));
    let (width, w) = (width as usize * 4, w as usize * 4);
    for (y, row) in canvas.chunks_exact(w).enumerate() {
        match y
            .checked_sub(2)
            .and_then(|y| frame.chunks_exact(width).nth(y))
        {
            Some(expected) => {
                assert_eq!(&row[16..16 + width], expected);
                assert!(row[..16].iter().chain(&row[16 + width..]).all(|&b| b == 0));
            }
            None => assert!(row.iter().all(|&byte| byte == 0)),
        }
    }
}

#[test]
fn rejects_images_over_the_limit() {
    for (file, width, height, _) in SAMPLES {
        let pixels = u64::from(width) * u64::from(height);
        assert!(decode(file, pixels).is_ok());
        assert!(matches!(
            decode(file, pixels - 1),
            Err(crate::Error::TooLarge)
        ));
    }
}

#[test]
fn survives_cut_and_changed_files() {
    // Always the same numbers, so that a failure can be repeated.
    let mut state = 1_u64;
    let mut random = |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as usize % limit
    };
    for (file, ..) in SAMPLES {
        for length in (0..file.len()).step_by(1 + file.len() / 64) {
            assert!(decode(&file[..length], MAX_PIXELS).is_err());
        }
        for _ in 0..200 {
            let mut file = file.to_vec();
            for _ in 0..=random(4) {
                let near = if random(2) == 0 { 80 } else { file.len() };
                let at = random(near.min(file.len()));
                file[at] = random(256) as u8;
            }
            // Any answer is good if it does not panic.
            let _ = decode(&file, MAX_PIXELS);
        }
    }
}
