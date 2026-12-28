// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The fonts of the system, ready for every chapter, and the damaged ones of the book.
//!
//! When a book says its language, `fontique` asks the system again and again which font
//! has the letters of a script, once for each piece of text. That was most of the time
//! of opening a chapter. It only remembers the answer without a language, which is the
//! same one, so it is asked for here before.

use std::sync::{Arc, OnceLock};

use anyrender::recording::{RenderCommand, Scene};
use parley::{
    FontContext,
    fontique::{Blob, Collection, CollectionOptions, FallbackKey, Script, SourceCache},
};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, Size},
    outline::{DrawSettings, pen::NullPen},
    raw::{TableProvider, types::F2Dot14},
};

/// The usual ones, those of formulas and signs, and those without a script of their own.
const SCRIPTS: [&[u8; 4]; 28] = [
    b"Zyyy", b"Zinh", b"Zzzz", b"Latn", b"Grek", b"Cyrl", b"Hani", b"Hira", b"Kana", b"Hang",
    b"Bopo", b"Arab", b"Hebr", b"Armn", b"Geor", b"Deva", b"Beng", b"Guru", b"Gujr", b"Taml",
    b"Telu", b"Knda", b"Mlym", b"Sinh", b"Thai", b"Ethi", b"Tibt", b"Khmr",
];

pub(super) fn context() -> FontContext {
    static FONTS: OnceLock<Collection> = OnceLock::new();
    let collection = FONTS.get_or_init(|| {
        let mut collection = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: true,
        });
        // As Blitz does for the dots of its lists.
        let bullets = Blob::new(Arc::new(blitz_dom::BULLET_FONT) as _);
        collection.register_fonts(bullets, None);
        for script in SCRIPTS {
            let key = FallbackKey::new(Script::from_bytes(*script), None);
            let _ = collection.fallback_families(key).count();
        }
        collection
    });
    FontContext {
        collection: collection.clone(),
        source_cache: SourceCache::new_shared(),
    }
}

/// Whether a file is a font without what is needed to draw any letter.
pub(super) fn is_useless(file: &[u8]) -> bool {
    if file.starts_with(b"wOFF") {
        // Its tables are compressed, but not their names.
        let count = file.get(12..14).map_or(0, |count| {
            usize::from(u16::from_be_bytes([count[0], count[1]]))
        });
        let tables = file.get(44..).unwrap_or_default().as_chunks::<20>().0;
        return !tables
            .iter()
            .take(count)
            .any(|table| table.starts_with(b"head"));
    }
    FontRef::from_index(file, 0).is_ok_and(|font| font.head().is_err())
}

/// Removes the letters that cannot be drawn.
pub(super) fn remove_damaged(scene: &mut Scene) {
    for command in &mut scene.commands {
        let RenderCommand::GlyphRun(run) = command else {
            continue;
        };
        let file = run.font_data.data.as_ref();
        let font = FontRef::from_index(file, run.font_data.index).ok();
        let Some(font) = font.filter(|font| font.head().is_ok()) else {
            run.glyphs.clear();
            continue;
        };
        let coords = run.normalized_coords.iter();
        let coords: Vec<_> = coords.map(|&coord| F2Dot14::from_bits(coord)).collect();
        let outlines = font.outline_glyphs();
        let size = Size::new(run.font_size);
        run.glyphs.retain(|glyph| {
            // Without an outline it can be a space or a picture.
            outlines.get(GlyphId::new(glyph.id)).is_none_or(|glyph| {
                let settings = DrawSettings::unhinted(size, LocationRef::new(&coords));
                glyph.draw(settings, &mut NullPen).is_ok()
            })
        });
    }
}
