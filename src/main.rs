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

use minji::{Comic, Epub, EpubLayout, EpubStyle, Format, Image, Pdf, Target};

/// Pixels for each point of a PDF page: 144 for each inch.
const PDF_SCALE: f32 = 2.0;

const USAGE: &str = "Usage:
  minji FILE                  show what the file is
  minji FILE PAGE OUTPUT.png  save a page, or the first one of an EPUB chapter
  minji FILE --cover OUTPUT.png  save the cover of an EPUB as a new image
  minji FILE --text PAGE      show the text of a PDF page or an EPUB chapter
  minji FILE --find WORDS     search in a PDF or an EPUB
  minji FILE --contents       show the contents of a PDF or an EPUB
  minji FILE --links PAGE     show where the links of a PDF page go";

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let result = match args.as_slice() {
        [file] => describe(file.as_ref()),
        [file, option] if option == "--contents" => show_contents(file.as_ref()),
        [file, option, output] if option == "--cover" => save_cover(file.as_ref(), output.as_ref()),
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
    let format = Format::detect(&head).ok_or("this type of file is not supported")?;
    // Some books do not start with the mark that says what they are.
    if format == Format::Zip && Epub::open(path).is_ok() {
        return Ok(Format::Epub);
    }
    Ok(format)
}

fn describe(path: &Path) -> Result<(), Box<dyn Error>> {
    let format = detect(path)?;
    println!("Format: {format:?}");
    match format {
        Format::Zip | Format::Rar => describe_comic(&Comic::open(path)?),
        Format::Pdf => describe_pdf(&Pdf::open(path)?),
        Format::Epub => describe_epub(&Epub::open(path)?),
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

fn describe_epub<R: Read + Seek>(book: &Epub<R>) {
    let info = book.info();
    describe_book(&info.title, &info.author);
    if let Some(language) = &info.language {
        println!("Language: {language}");
    }
    if info.right_to_left {
        println!("Reads from right to left");
    }
    if info.fixed_layout {
        println!("Pages with a fixed design");
    }
    println!("Chapters: {}", book.chapter_count());
    for chapter in 0..book.chapter_count() {
        let apart = if book.is_main_chapter(chapter) {
            ""
        } else {
            "  (apart)"
        };
        let name = book.chapter_name(chapter).unwrap_or("?");
        println!("{:>5}  {name}{apart}", chapter + 1);
    }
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
        return Err("this does not work with this type of file for now".into());
    }
    Ok(Pdf::open(path)?)
}

fn show_text(path: &Path, page: usize) -> Result<(), Box<dyn Error>> {
    if detect(path)? == Format::Epub {
        let chapter = Epub::open(path)?.chapter(page - 1, &EpubLayout::default())?;
        println!("{}", chapter.copy(0..chapter.text().len()));
        return Ok(());
    }
    println!("{}", open_pdf(path)?.text(page - 1)?.text());
    Ok(())
}

fn show_contents(path: &Path) -> Result<(), Box<dyn Error>> {
    if detect(path)? == Format::Epub {
        for heading in Epub::open(path)?.contents() {
            let (chapter, part) = match &heading.place {
                Some(place) => (
                    (place.chapter + 1).to_string(),
                    place.part.as_ref().map(|part| format!("  #{part}")),
                ),
                None => ("-".to_owned(), None),
            };
            let space = "  ".repeat(heading.level);
            println!(
                "{chapter:>5}  {space}{}{}",
                heading.title,
                part.unwrap_or_default()
            );
        }
        return Ok(());
    }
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

/// Shows the paragraph of each result, with its chapter.
fn find_in_epub(path: &Path, words: &str) -> Result<(), Box<dyn Error>> {
    let mut book = Epub::open(path)?;
    let mut count = 0;
    for number in 0..book.chapter_count() {
        let chapter = book.chapter(number, &EpubLayout::default())?;
        for found in chapter.find(words) {
            count += 1;
            let before = chapter.copy(0..found.start).lines().last();
            let after = chapter.copy(found.start..chapter.text().len());
            println!(
                "Chapter {}: …{} {}…",
                number + 1,
                last_words(before.unwrap_or_default()),
                after
                    .chars()
                    .take(60)
                    .collect::<String>()
                    .replace('\n', " ")
            );
        }
    }
    println!("Results: {count}");
    Ok(())
}

/// The end of a text, to know what is around a result.
fn last_words(text: &str) -> &str {
    let start = text.char_indices().rev().nth(30).map_or(0, |(at, _)| at);
    &text[start..]
}

/// Shows the line of each result, with its page and its place in points.
fn find(path: &Path, words: &str) -> Result<(), Box<dyn Error>> {
    if detect(path)? == Format::Epub {
        return find_in_epub(path, words);
    }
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
        Format::Zip | Format::Rar => Comic::open(path)?.page(page - 1)?,
        Format::Pdf => Pdf::open(path)?.page(page - 1, PDF_SCALE)?,
        Format::Epub => {
            // The first page of the chapter, with the design of the book.
            let layout = EpubLayout {
                style: EpubStyle::Book { font_size: 16.0 },
                ..EpubLayout::default()
            };
            Epub::open(path)?.chapter(page - 1, &layout)?.draw_page(0)?
        }
        _ => return Err("this type of file cannot be drawn for now".into()),
    };
    save(&image, output)?;
    println!("Page {page}: {}x{}", image.width(), image.height());
    Ok(())
}

fn save_cover(path: &Path, output: &Path) -> Result<(), Box<dyn Error>> {
    if detect(path)? != Format::Epub {
        return Err("this only works with EPUB books; use PAGE 1 for the others".into());
    }
    let image = Epub::open(path)?.cover()?.ok_or("the book has no cover")?;
    save(&image, output)?;
    println!("Cover: {}x{}", image.width(), image.height());
    Ok(())
}

/// Makes a new file every time, so that a mistake cannot overwrite a book.
fn save(image: &Image, output: &Path) -> Result<(), Box<dyn Error>> {
    let mut file = BufWriter::new(File::create_new(output)?);
    image.write_png(&mut file)?;
    file.flush()?;
    Ok(())
}
