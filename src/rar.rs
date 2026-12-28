// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! RAR archives, read with the `rars` crate. Nothing else in Minji knows about it.

use std::{
    collections::HashMap,
    io::{Read, Seek},
    panic::{AssertUnwindSafe, catch_unwind},
};

use rars::{ArchiveReadOptions, ArchiveReader, ErrorKind, MembersIter, filename};

use crate::{Error, archive::MAX_ENTRIES};

/// What a file needs of the ones before it to be unpacked.
const MAX_DICTIONARY: u64 = 256 << 20;
/// Of a solid archive, whose files are kept.
const MAX_SOLID_BYTES: u64 = 1 << 30;
/// A larger one is unpacked without keeping it, as the ones after it need that.
const MAX_SOLID_FILE: u64 = 64 << 20;

/// The files of a RAR. Each one is read only when asked for, but in a solid archive,
/// where each needs all the ones before, they are kept to not begin again.
pub(crate) struct Rar {
    archive: rars::Archive,
    files: Vec<Entry>,
    solid: Option<Solid>,
}

struct Entry {
    raw_name: Vec<u8>,
    name: String,
    size: u64,
    is_file: bool,
    is_encrypted: bool,
    is_split: bool,
}

impl Rar {
    pub(crate) const SIGNATURE: &[u8] = b"Rar!";

    pub(crate) fn new(reader: impl Read + Seek + Send + 'static) -> Result<Self, Error> {
        guard(|| {
            let mut options = options();
            // Folders, comments and the like also have a header.
            options.max_header_count = Some(2 * MAX_ENTRIES as u64);
            let archive =
                ArchiveReader::read_reader_with_options(reader, options).map_err(from_rars)?;
            let mut is_solid = false;
            let mut files = Vec::new();
            for member in archive.members() {
                is_solid |= member.is_solid();
                let name = decode_name(&member.meta.name, member.name_is_unicode());
                files.push(Entry {
                    name,
                    size: member.meta.unpacked_size,
                    is_file: !member.meta.is_directory && !member.meta.is_redirection,
                    is_encrypted: member.meta.is_encrypted,
                    is_split: member.meta.is_split_before || member.meta.is_split_after,
                    raw_name: member.meta.name,
                });
            }
            if files.len() > MAX_ENTRIES {
                return Err(Error::TooLarge);
            }
            Ok(Self {
                archive,
                files,
                solid: is_solid.then(Solid::default),
            })
        })
    }

    /// The names of the files, with `/` between folders, and their numbers.
    pub(crate) fn names(&self) -> Vec<(String, usize)> {
        let files = self.files.iter().enumerate();
        files
            .filter(|(_, file)| file.is_file)
            .map(|(entry, file)| (file.name.clone(), entry))
            .collect()
    }

    /// The first bytes of a file, or all if it has less. Nothing checks them.
    pub(crate) fn start(&mut self, entry: usize, count: u64) -> Result<Vec<u8>, Error> {
        self.check(entry, u64::MAX)?;
        if self.solid.is_some() {
            let file = self.unpacked(entry)?;
            return Ok(file[..file.len().min(count as usize)].to_vec());
        }
        guard(|| {
            let mut bytes = Vec::new();
            self.archive
                .open_member(entry, options())
                .map_err(from_rars)?
                .take(count)
                .read_to_end(&mut bytes)
                .map_err(|error| from_rars(error.into()))?;
            Ok(bytes)
        })
    }

    /// Reads a whole file; the archive checks its CRC when it ends.
    pub(crate) fn read(&mut self, entry: usize, limit: u64) -> Result<Vec<u8>, Error> {
        self.check(entry, limit)?;
        if self.solid.is_some() {
            let file = self.unpacked(entry)?;
            if file.len() as u64 > limit {
                return Err(Error::TooLarge);
            }
            return Ok(file.to_vec());
        }
        guard(|| {
            let mut options = options();
            options.max_member_output_bytes = Some(limit);
            self.archive
                .read_member_at_with_options(entry, options)
                .map_err(from_rars)?
                .ok_or_else(missing)
        })
    }

    /// Fails early with what can be known without reading the file.
    fn check(&self, entry: usize, limit: u64) -> Result<(), Error> {
        let file = self.files.get(entry).ok_or_else(missing)?;
        if file.is_encrypted {
            return Err(Error::Encrypted);
        }
        if file.is_split {
            let detail = "the RAR is only one part of several";
            return Err(Error::Damaged(detail.into()));
        }
        if file.size > limit {
            return Err(Error::TooLarge);
        }
        Ok(())
    }

    /// A file of a solid archive, unpacking all until it if that has not been done.
    fn unpacked(&mut self, entry: usize) -> Result<&[u8], Error> {
        if self.files[entry].size > MAX_SOLID_FILE {
            return Err(Error::TooLarge);
        }
        let solid = self.solid.get_or_insert_default();
        guard(|| solid.advance(&self.archive, &self.files, entry))?;
        match solid.done.get(&entry) {
            Some(Ok(file)) => Ok(file),
            Some(Err(error)) => Err(copy(error)),
            None => Err(solid.end.as_ref().map_or_else(missing, copy)),
        }
    }
}

/// How far a solid archive has been unpacked.
#[derive(Default)]
struct Solid {
    /// It unpacks a little ahead in its own thread.
    rest: Option<MembersIter>,
    /// All the files before this one have been seen.
    next: usize,
    done: HashMap<usize, Result<Vec<u8>, Error>>,
    /// Why nothing else can be read.
    end: Option<Error>,
}

impl Solid {
    fn advance(
        &mut self,
        archive: &rars::Archive,
        files: &[Entry],
        entry: usize,
    ) -> Result<(), Error> {
        while self.next <= entry && self.end.is_none() {
            let rest = match &mut self.rest {
                Some(rest) => rest,
                None => {
                    let readable = |file: &Entry| {
                        file.is_file && !file.is_encrypted && file.size <= MAX_SOLID_FILE
                    };
                    let all: Vec<_> = (0..files.len()).filter(|&i| readable(&files[i])).collect();
                    let mut options = options();
                    options.max_total_output_bytes = Some(MAX_SOLID_BYTES);
                    self.rest.insert(
                        archive
                            .read_members_iter(&all, options)
                            .map_err(from_rars)?,
                    )
                }
            };
            match rest.next() {
                Some(Ok((entry, file))) => {
                    self.done.insert(entry, Ok(file));
                    self.next = entry + 1;
                }
                Some(Err(error)) => {
                    // It says the name of the file but not its number.
                    let name = error.contexts().find_map(|context| match context {
                        rars::Error::AtEntry { name, .. } => Some(name),
                        _ => None,
                    });
                    let failed = name.and_then(|name| {
                        (self.next..files.len()).find(|&entry| files[entry].raw_name == *name)
                    });
                    let error = from_rars(error);
                    match failed {
                        Some(entry) => {
                            self.next = entry + 1;
                            self.done.insert(entry, Err(error));
                        }
                        // If it can go on, the next one says where it is.
                        None => self.done.extend([(self.next, Err(error))]),
                    }
                }
                None => self.end = Some(missing()),
            }
        }
        if self.end.is_some() {
            self.rest = None;
        }
        Ok(())
    }
}

fn options() -> ArchiveReadOptions<'static> {
    let mut options = ArchiveReadOptions::default();
    options.rar50_dictionary_size_limit = Some(MAX_DICTIONARY);
    options
}

/// Old archives do not say how their names are written.
fn decode_name(name: &[u8], is_unicode: bool) -> String {
    let encoding = std::str::from_utf8(name)
        .is_err()
        .then_some(filename::LegacyNameEncoding::Cp437);
    let name = filename::decoded_name(name, is_unicode, encoding).unwrap_or(name.into());
    String::from_utf8_lossy(&name).replace('\\', "/")
}

fn missing() -> Error {
    Error::Damaged("the RAR ends before this file".into())
}

/// The same error for each time that the file is asked for.
fn copy(error: &Error) -> Error {
    match error {
        Error::TooLarge => Error::TooLarge,
        Error::Encrypted => Error::Encrypted,
        Error::Damaged(detail) => Error::Damaged(detail.clone()),
        error => Error::Damaged(error.to_string()),
    }
}

/// Turns a panic into an error, as with hayro.
fn guard<T>(work: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    // After a panic, what was unpacked before is still whole.
    catch_unwind(AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err(Error::Damaged("the RAR could not be processed".into())))
}

/// Not a `From`, which would be public.
fn from_rars(error: rars::Error) -> Error {
    if let rars::Error::FeatureDisabled {
        feature: "encryption",
    } = error.root_cause()
    {
        return Error::Encrypted;
    }
    match error.kind() {
        ErrorKind::PasswordRequired | ErrorKind::BadPassword => Error::Encrypted,
        ErrorKind::ResourceLimit => Error::TooLarge,
        ErrorKind::Io => match error.root_cause() {
            rars::Error::Io(io) => std::io::Error::new(io.kind, error.to_string()).into(),
            _ => Error::Damaged(error.to_string()),
        },
        _ => Error::Damaged(error.to_string()),
    }
}
