// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Measures how long a book takes to open and draw:
//! `cargo run --release --example speed -- FILE`

use std::{env, error::Error, path::Path, time::Instant};

use minji::{Comic, Image, Pdf};

const ROUNDS: usize = 5;
/// How wide the pages of a PDF are drawn, in pixels.
const PDF_WIDTH: f32 = 1000.0;

enum Book {
    Comic(Comic<std::io::BufReader<std::fs::File>>),
    Pdf(Pdf),
}

impl Book {
    fn open(path: &Path) -> Result<Self, minji::Error> {
        if path
            .extension()
            .is_some_and(|end| end.eq_ignore_ascii_case("pdf"))
        {
            Pdf::open(path).map(Self::Pdf)
        } else {
            Comic::open(path).map(Self::Comic)
        }
    }

    fn page_count(&self) -> usize {
        match self {
            Self::Comic(comic) => comic.page_count(),
            Self::Pdf(pdf) => pdf.page_count(),
        }
    }

    fn page(&mut self, page: usize) -> Result<Image, minji::Error> {
        match self {
            Self::Comic(comic) => comic.page(page),
            Self::Pdf(pdf) => pdf.page(page, PDF_WIDTH / pdf.page_size(page)?.0),
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args_os().nth(1).ok_or("Usage: speed FILE")?;
    let path = Path::new(&path);
    let mut opening = Vec::new();
    let mut cover = Vec::new();
    let mut pages = Vec::new();
    let mut pixels = 0;
    for _ in 0..ROUNDS {
        let start = Instant::now();
        let mut book = Book::open(path)?;
        opening.push(milliseconds(start));
        book.page(0)?;
        cover.push(milliseconds(start));
        for page in 0..book.page_count() {
            let start = Instant::now();
            let image = book.page(page)?;
            pages.push(milliseconds(start));
            pixels += image.rgba().len() / 4;
        }
    }
    let total: f64 = pages.iter().sum();
    let speed = pixels as f64 / 1000.0 / total;
    println!("pages {}", pages.len() / ROUNDS);
    println!("open        median {:8.3} ms", median(&mut opening));
    println!("open+cover  median {:8.3} ms", median(&mut cover));
    println!("page        median {:8.3} ms", median(&mut pages));
    println!("page        worst  {:8.3} ms", pages[pages.len() - 1]);
    println!("speed              {speed:8.1} megapixels/s");
    Ok(())
}

fn milliseconds(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

/// Sorts the times and returns the middle one.
fn median(times: &mut [f64]) -> f64 {
    times.sort_by(f64::total_cmp);
    times[times.len() / 2]
}
