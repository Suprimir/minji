// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A small program to try the engine on a file.

use std::{env, fs::File, io::Read, process::ExitCode};

fn main() -> ExitCode {
    let Some(path) = env::args_os().nth(1) else {
        eprintln!("Usage: minji FILE");
        return ExitCode::from(2);
    };
    let mut head = Vec::new();
    if let Err(error) = File::open(path).and_then(|file| file.take(1024).read_to_end(&mut head)) {
        eprintln!("Cannot read the file: {error}");
        return ExitCode::FAILURE;
    }
    match minji::Format::detect(&head) {
        Some(format) => {
            println!("{format:?}");
            ExitCode::SUCCESS
        }
        None => {
            eprintln!("This type of file is not supported.");
            ExitCode::FAILURE
        }
    }
}
