// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A small program to try the engine on a file.

use std::{
    env,
    error::Error,
    ffi::{OsStr, OsString},
    fs::File,
    io::{BufWriter, Read, Seek, Write},
    path::Path,
    process::ExitCode,
};

use minji::{Comic, Format, Pdf, Target};

/// Pixels for each point of a PDF page: 144 for each inch.
const PDF_SCALE: f32 = 2.0;

const USAGE: &str = "Usage:
  minji FILE                  show what the file is
  minji FILE PAGE OUTPUT.png  save a page as a new image
  minji FILE --text PAGE      show the text of a PDF page
  minji FILE --find WORDS     search in a PDF
  minji FILE --contents       show the contents of a PDF
  minji FILE --links PAGE     show where the links of a PDF page go";

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [file] => describe(file.as_ref()),
        [file, option] if option == "--contents" => show_contents(file.as_ref()),
        [file, option, page] if option == "--links" => {
            page_number(page).and_then(|page| show_links(file.as_ref(), page))
        }
        [file, option, page] if option == "--text" => {
            page_number(page).and_then(|page| show_text(file.as_ref(), page))
        }
        [file, option, words] if option == "--find" => {
            find(file.as_ref(), &words.to_string_lossy())
        }
        [file, page, output] => {
            page_number(page).and_then(|page| save_page(file.as_ref(), page, output.as_ref()))
        }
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

fn page_number(text: &OsStr) -> Result<usize, Box<dyn Error>> {
    match text.to_str().and_then(|text| text.parse().ok()) {
        Some(page) if page > 0 => Ok(page),
        _ => Err("PAGE must be a number, from 1".into()),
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

fn open_pdf(path: &Path) -> Result<Pdf, Box<dyn Error>> {
    if detect(path)? != Format::Pdf {
        return Err("this only works with PDF documents for now".into());
    }
    Ok(Pdf::open(path)?)
}

fn show_text(path: &Path, page: usize) -> Result<(), Box<dyn Error>> {
    println!("{}", open_pdf(path)?.text(page - 1)?.text());
    Ok(())
}

fn show_contents(path: &Path) -> Result<(), Box<dyn Error>> {
    for heading in open_pdf(path)?.contents()? {
        let page = heading
            .place
            .map_or("-".to_owned(), |place| (place.page + 1).to_string());
        println!("{page:>5}  {}{}", "  ".repeat(heading.level), heading.title);
    }
    Ok(())
}

fn show_links(path: &Path, page: usize) -> Result<(), Box<dyn Error>> {
    let pdf = open_pdf(path)?;
    let text = pdf.text(page - 1)?;
    for link in pdf.links(page - 1)? {
        let words: Vec<_> = link
            .areas
            .iter()
            .map(|area| {
                let middle = f32::midpoint(area.top, area.bottom);
                &text.text()[text.select((area.left, middle), (area.right, middle))]
            })
            .collect();
        match link.target {
            Target::Place(place) => print!("page {}", place.page + 1),
            Target::Address(address) => print!("{address}"),
            _ => print!("?"),
        }
        println!("  {}", words.join(" ").replace('\n', " "));
    }
    Ok(())
}

/// Shows the line of each result, with its page and its place in points.
fn find(path: &Path, words: &str) -> Result<(), Box<dyn Error>> {
    let pdf = open_pdf(path)?;
    let mut count = 0;
    for number in 0..pdf.page_count() {
        let page = pdf.text(number)?;
        let text = page.text();
        for found in page.find(words) {
            let start = text[..found.start].rfind('\n').map_or(0, |at| at + 1);
            let end = text[found.end..]
                .find('\n')
                .map_or(text.len(), |at| found.end + at);
            let line = text[start..end].replace('\n', " ");
            let place = page.bounds(found);
            let (x, y) = place
                .first()
                .map_or((0.0, 0.0), |place| (place.left, place.top));
            println!("{:>5}  {x:.0},{y:.0}  {line}", number + 1);
            count += 1;
        }
    }
    println!("Found: {count}");
    Ok(())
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
