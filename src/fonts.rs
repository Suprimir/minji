// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Fonts of the system for Chinese, Japanese and Korean, when a document does
//! not include its own. They are too large to be part of Minji.

use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex, PoisonError},
};

use fontdb::{Database, Family, Query, Source, Weight};
use hayro::hayro_interpret::{
    font::{FallbackFontQuery, FontData},
    hayro_cmap::CidFamily,
};

/// Looking for the fonts takes time, so it waits until a document needs one.
static SYSTEM: LazyLock<Database> = LazyLock::new(|| {
    let mut fonts = Database::new();
    fonts.load_system_fonts();
    fonts
});

/// The font files in use. A single file usually has all of these languages.
static LOADED: LazyLock<Mutex<HashMap<PathBuf, FontData>>> = LazyLock::new(Mutex::default);

/// Usual fonts on Linux, Windows and macOS: first the ones with serifs, as in
/// most books, and then the ones without.
struct Names {
    serif: &'static [&'static str],
    sans: &'static [&'static str],
}

const JAPANESE: Names = Names {
    serif: &[
        "Noto Serif CJK JP",
        "Source Han Serif",
        "Yu Mincho",
        "MS Mincho",
        "Hiragino Mincho ProN",
    ],
    sans: &[
        "Noto Sans CJK JP",
        "Source Han Sans",
        "Yu Gothic",
        "MS Gothic",
        "Hiragino Sans",
    ],
};
const SIMPLIFIED: Names = Names {
    serif: &[
        "Noto Serif CJK SC",
        "Source Han Serif SC",
        "SimSun",
        "Songti SC",
    ],
    sans: &[
        "Noto Sans CJK SC",
        "Source Han Sans SC",
        "Microsoft YaHei",
        "PingFang SC",
        "Hiragino Sans GB",
        "STHeiti",
    ],
};
const TRADITIONAL: Names = Names {
    serif: &[
        "Noto Serif CJK TC",
        "Source Han Serif TC",
        "PMingLiU",
        "MingLiU",
        "Songti TC",
    ],
    sans: &[
        "Noto Sans CJK TC",
        "Source Han Sans TC",
        "Microsoft JhengHei",
        "PingFang TC",
        "Heiti TC",
    ],
};
const KOREAN: Names = Names {
    serif: &[
        "Noto Serif CJK KR",
        "Source Han Serif K",
        "Batang",
        "AppleMyungjo",
    ],
    sans: &[
        "Noto Sans CJK KR",
        "Source Han Sans K",
        "Malgun Gothic",
        "Apple SD Gothic Neo",
    ],
};

/// The best font for a document that does not include its own, and its place in
/// the file. Only for Chinese, Japanese and Korean, so that other documents
/// look the same on every system.
pub fn find(wanted: &FallbackFontQuery) -> Option<(FontData, u32)> {
    let names = match wanted.character_collection.as_ref()?.family {
        CidFamily::AdobeJapan1 => JAPANESE,
        CidFamily::AdobeGB1 => SIMPLIFIED,
        CidFamily::AdobeCNS1 => TRADITIONAL,
        CidFamily::AdobeKorea1 => KOREAN,
        _ => return None,
    };
    let (first, second) = if wanted.is_serif {
        (names.serif, names.sans)
    } else {
        (names.sans, names.serif)
    };
    let families: Vec<_> = first
        .iter()
        .chain(second)
        .map(|name| Family::Name(name))
        .collect();
    let weight = if wanted.is_bold {
        Weight::BOLD
    } else {
        Weight::NORMAL
    };
    let font = SYSTEM.query(&Query {
        families: &families,
        weight,
        ..Query::default()
    })?;
    let (Source::File(path) | Source::SharedFile(path, _), index) = SYSTEM.face_source(font)?
    else {
        return None;
    };
    let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(font) = loaded.get(&path) {
        return Some((font.clone(), index));
    }
    let font: FontData = Arc::new(fs::read(&path).ok()?);
    loaded.insert(path, font.clone());
    Some((font, index))
}
