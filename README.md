# Minji

An engine, written in Rust, that opens and draws PDF, EPUB and comic files
on Linux, Windows and macOS. It is being built for
[Hanni](https://github.com/Suprimir/hanni), and other programs can use it too.

**Experimental.** Minji recognizes the type of a file and draws CBZ and
CBR comics with PNG, JPEG, WebP and GIF pages. It also draws PDF documents, finds and selects
their text, and reads their contents and links. Of EPUB books it reads the title,
author, chapters, contents and cover, and draws each chapter in pages or as one long
strip, with search, selection, highlights and links. Pages with a fixed design are fitted
to the space, and words can be cut with hyphens in 24 languages. Japanese books
can have small readings over their letters and text from top to bottom. MathML formulas
are drawn too. It does not open comics with a password or in several parts.

A damaged book can still take too much time or memory. Open files that you do not
trust in a separate process with limits.

## In a program

Minji is not on crates.io. It needs Rust 1.96:

```toml
[dependencies]
minji = { git = "https://github.com/Suprimir/minji" }
```

```rust,no_run
use minji::{Epub, EpubLayout};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut book = Epub::open("book.epub")?;
    let mut chapter = book.chapter(0, &EpubLayout::default())?;
    for page in 0..chapter.page_count() {
        let file = std::fs::File::create(format!("page-{page}.png"))?;
        chapter.draw_page(page)?.write_png(file)?;
    }
    Ok(())
}
```

Run `cargo doc --no-deps --open` in the Minji repository for more examples.
See the [list of changes](CHANGELOG.md) before updating.

## In a terminal

```sh
cargo run --release -- comic.cbz             # title, author and pages
cargo run --release -- comic.cbz 1 cover.png # save a page as an image
cargo run --release -- book.pdf 1 page.png   # the same with a PDF
cargo run --release -- book.pdf --text 1     # the text of a page
cargo run --release -- book.pdf --find "two words"
cargo run --release -- book.pdf --contents
cargo run --release -- book.pdf --links 1
cargo run --release -- book.epub              # title, author and chapters
cargo run --release -- book.epub --contents
cargo run --release -- book.epub --cover cover.png
cargo run --release -- book.epub 3 page.png   # the first page of the third chapter
cargo run --release -- book.epub --text 3
cargo run --release -- book.epub --find "two words"
```

See the [plan](docs/plan.md) for what is known to fail and what comes next.

## License

[Mozilla Public License 2.0](LICENSE). Any program can use Minji, but changes to
Minji's own files must be shared when they are distributed.
