// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The fonts of the system, ready for every chapter.
//!
//! When a book says its language, `fontique` asks the system again and again which font
//! has the letters of a script, once for each piece of text. That was most of the time
//! of opening a chapter. It only remembers the answer without a language, which is the
//! same one, so it is asked for here before.

use std::sync::{Arc, OnceLock};

use parley::{
    FontContext,
    fontique::{Blob, Collection, CollectionOptions, FallbackKey, Script, SourceCache},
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
