// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::io::{Read, Seek};

use zip::{ZipArchive, result::ZipError};

use crate::Error;

pub(crate) const MAX_ENTRIES: usize = 20_000;

/// The files of a ZIP. Each one is read only when asked for.
pub(crate) struct Archive<R> {
    zip: ZipArchive<R>,
}

impl<R: Read + Seek> Archive<R> {
    pub(crate) fn new(reader: R) -> Result<Self, Error> {
        let zip = ZipArchive::new(reader).map_err(from_zip)?;
        if zip.len() > MAX_ENTRIES {
            return Err(Error::TooLarge);
        }
        Ok(Self { zip })
    }

    /// The names of the files, with `/` between folders, and their numbers.
    pub(crate) fn names(&mut self) -> Result<Vec<(String, usize)>, Error> {
        let mut names = Vec::new();
        for entry in 0..self.zip.len() {
            let file = self.zip.by_index_data(entry).map_err(from_zip)?;
            if !file.is_file() {
                continue;
            }
            // Many programs store UTF-8 names without marking them as such.
            let name = match std::str::from_utf8(file.name_raw()) {
                Ok(name) => name.to_owned(),
                Err(_) => file.name().map_err(from_zip)?.into_owned(),
            };
            names.push((name.replace('\\', "/"), entry));
        }
        Ok(names)
    }

    /// The first bytes of a file, or all if it has less. Nothing checks them.
    pub(crate) fn start(&mut self, entry: usize, count: u64) -> Result<Vec<u8>, Error> {
        if self.zip.by_index_data(entry).map_err(from_zip)?.encrypted() {
            return Err(Error::Encrypted);
        }
        let mut bytes = Vec::new();
        self.zip
            .by_index(entry)
            .map_err(from_zip)?
            .take(count)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// Reads a whole file; the archive checks its CRC when it ends.
    pub(crate) fn read(&mut self, entry: usize, limit: u64) -> Result<Vec<u8>, Error> {
        if self.zip.by_index_data(entry).map_err(from_zip)?.encrypted() {
            return Err(Error::Encrypted);
        }
        let file = self.zip.by_index(entry).map_err(from_zip)?;
        // The declared size may be false, so it only serves to fail early.
        if file.size() > limit {
            return Err(Error::TooLarge);
        }
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(Error::TooLarge);
        }
        Ok(bytes)
    }
}

/// Not a `From`, which would be public.
fn from_zip(error: ZipError) -> Error {
    match error {
        ZipError::Io(error) => error.into(),
        error => Error::Damaged(error.to_string()),
    }
}
