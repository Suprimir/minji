// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Measures how long a comic takes to open and draw:
//! `cargo run --release --example speed -- comic.cbz`

use std::{env, error::Error, time::Instant};

use minji::Comic;

const ROUNDS: usize = 5;

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args_os().nth(1).ok_or("Usage: speed COMIC.cbz")?;
    let mut opening = Vec::new();
    let mut cover = Vec::new();
    let mut pages = Vec::new();
    let mut pixels = 0;
    for _ in 0..ROUNDS {
        let start = Instant::now();
        let mut comic = Comic::open(&path)?;
        opening.push(milliseconds(start));
        comic.page(0)?;
        cover.push(milliseconds(start));
        for page in 0..comic.page_count() {
            let start = Instant::now();
            let image = comic.page(page)?;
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
