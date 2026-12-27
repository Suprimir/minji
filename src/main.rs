// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A small program to try the engine on a file.

use std::{
    env,
    error::Error,
    ffi::OsString,
    fs::File,
    io::{BufWriter, Read, Seek, Write},
    path::Path,
    process::ExitCode,
};

use minji::{Comic, Format, Pdf};

/// Pixels for each point of a PDF page: 144 for each inch.
const PDF_SCALE: f32 = 2.0;

const USAGE: &str = "Usage:
  minji FILE                  show what the file is
  minji FILE PAGE OUTPUT.png  save a page as a new image";

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [file] => describe(file.as_ref()),
        [file, page, output] => match page.to_str().and_then(|page| page.parse().ok()) {
            Some(page) if page > 0 => save_page(file.as_ref(), page, output.as_ref()),
            _ => Err("PAGE must be a number, from 1".into()),
        },
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn detect(path: &Path) -> Result<Format, Box<dyn Error>> {
    let mut head = Vec::new();
    File::open(path)?.take(1024).read_to_end(&mut head)?;
    Format::detect(&head).ok_or_else(|| "this type of file is not supported".into())
}

fn describe(path: &Path) -> Result<(), Box<dyn Error>> {
    let format = detect(path)?;
    println!("Format: {format:?}");
    match format {
        Format::Zip => describe_comic(&Comic::open(path)?),
        Format::Pdf => describe_pdf(&Pdf::open(path)?),
        _ => {}
    }
    Ok(())
}

fn describe_comic<R: Read + Seek>(comic: &Comic<R>) {
    let info = comic.info();
    describe_book(&info.title, &info.author);
    if info.right_to_left {
        println!("Reads from right to left");
    }
    println!("Pages:  {}", comic.page_count());
    for page in 0..comic.page_count() {
        println!("{:>5}  {}", page + 1, comic.page_name(page).unwrap_or("?"));
    }
}

fn describe_pdf(pdf: &Pdf) {
    let info = pdf.info();
    describe_book(&info.title, &info.author);
    println!("Pages:  {}", pdf.page_count());
}

fn describe_book(title: &Option<String>, author: &Option<String>) {
    if let Some(title) = title {
        println!("Title:  {title}");
    }
    if let Some(author) = author {
        println!("Author: {author}");
    }
}

fn save_page(path: &Path, page: usize, output: &Path) -> Result<(), Box<dyn Error>> {
    let image = match detect(path)? {
        Format::Zip => Comic::open(path)?.page(page - 1)?,
        Format::Pdf => Pdf::open(path)?.page(page - 1, PDF_SCALE)?,
        _ => return Err("only PDF documents and CBZ comics can be drawn for now".into()),
    };
    // A new file every time, so that a mistake cannot overwrite a book.
    let mut file = BufWriter::new(File::create_new(output)?);
    image.write_png(&mut file)?;
    file.flush()?;
    println!("Page {page}: {}x{}", image.width(), image.height());
    Ok(())
}
