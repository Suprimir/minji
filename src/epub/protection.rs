// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Fonts that a book hides with the two methods that are not DRM. The key is in
//! the book itself.

use std::collections::HashMap;

use sha1::{Digest, Sha1};

use super::path;
use crate::xml::Element;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Method {
    /// The one of the EPUB specification.
    Idpf,
    Adobe,
    /// Anything else needs a key that is not in the book.
    Unknown,
}

/// Which files are hidden, and how, according to `META-INF/encryption.xml`.
pub(super) fn methods(xml: &Element) -> HashMap<String, Method> {
    xml.descendants()
        .filter(|element| element.name == "EncryptedData")
        .filter_map(|data| {
            let algorithm = data.find("EncryptionMethod")?.attribute("Algorithm")?;
            let method = match algorithm {
                "http://www.idpf.org/2008/embedding" => Method::Idpf,
                "http://ns.adobe.com/pdf/enc#RC" => Method::Adobe,
                _ => Method::Unknown,
            };
            let file = data.find("CipherReference")?.attribute("URI")?;
            // Always from the root of the book.
            Some((path::key(&path::resolve("", file)?.0), method))
        })
        .collect()
}

/// Recovers a font. `identifiers` starts with the main one of the book. Nothing if
/// the key cannot be made.
pub(super) fn reveal(bytes: &mut [u8], method: Method, identifiers: &[String]) -> Option<()> {
    let (key, length) = match method {
        Method::Idpf => {
            let identifier: String = identifiers
                .first()?
                .chars()
                .filter(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'))
                .collect();
            (Sha1::digest(identifier).to_vec(), 1040)
        }
        Method::Adobe => (identifiers.iter().find_map(|id| uuid(id))?, 1024),
        Method::Unknown => return None,
    };
    for (byte, key) in bytes.iter_mut().take(length).zip(key.iter().cycle()) {
        *byte ^= key;
    }
    Some(())
}

fn uuid(identifier: &str) -> Option<Vec<u8>> {
    let text = identifier.trim();
    let text = text.strip_prefix("urn:").unwrap_or(text);
    let text = text.strip_prefix("uuid:").unwrap_or(text);
    let digits: Vec<_> = text
        .chars()
        .filter(|&c| c != '-')
        .map(|c| c.to_digit(16))
        .collect::<Option<_>>()?;
    (digits.len() == 32).then(|| {
        digits
            .as_chunks()
            .0
            .iter()
            .map(|[high, low]| (high * 16 + low) as u8)
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveals_with_the_key_of_the_book() {
        let ids = [
            "urn:x y".to_owned(),
            "urn:uuid:00010203-0405-0607-0809-0a0b0c0d0eff".to_owned(),
        ];
        let original = [7; 2000];
        let mut font = original;
        reveal(&mut font, Method::Idpf, &ids).unwrap();
        // The SHA-1 of "urn:xy".
        assert_eq!(font[0] ^ 7, Sha1::digest("urn:xy")[0]);
        assert_eq!(font[20], font[0]);
        assert_ne!(font[..1040], original[..1040]);
        assert_eq!(font[1040..], original[1040..]);

        let mut font = original;
        reveal(&mut font, Method::Adobe, &ids).unwrap();
        assert_eq!(font[..3], [7, 6, 5]);
        assert_eq!(font[15], 7 ^ 0xff);
        assert_eq!(font[1024..], original[1024..]);

        assert_eq!(reveal(&mut font, Method::Adobe, &ids[..1]), None);
        assert_eq!(reveal(&mut font, Method::Unknown, &ids), None);
    }
}
