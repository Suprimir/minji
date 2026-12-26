# Plan

## Purpose

Replace the separate Qt, Poppler and libarchive helpers that Hanni uses to show
books with one Rust library that needs no extra installation.

Minji opens a file, draws its pages, gives the text with its position, searches,
and reads the contents, cover and metadata. The library, windows, buttons, notes
and Kindle support stay in Hanni.

## Principles

- As native as possible: Rust, and nothing the reader has to install.
- Use existing crates for the hardest parts now. Replace one with our own code
  later only where that gives a clear benefit.
- One crate with a module per format. Split it only if it grows enough.
- Files are untrusted. Limit memory and size, and return an error, never panic.
- Never modify the original file.
- Test files are made by us or in the public domain.

## Steps

1. **Comics.** CBZ is done: page order, cover, `ComicInfo.xml`, and PNG, JPEG,
   WebP and GIF, with the `zip`, `image` and `quick-xml` crates and our own WebP. A
   damaged page gives an error without hiding the others. CBR depends on finding
   a RAR reader whose license fits.

   WebP has our own decoder, in `src/webp`, written from RFC 6386 and RFC 9649
   without copying another one. It gives the same pixels as libwebp and takes a
   little less time with one thread. It replaced `webp-turbo`, which is about
   20% faster but new and full of `unsafe` code. Ours has none: the vector
   instructions come from `fearless_simd`, which keeps it inside. In that code
   write the steps as `#[inline(always)]` functions, not as large closures, or
   they lose those instructions.
2. **PDF.** Try [hayro](https://crates.io/crates/hayro) against Poppler with the
   same files: fidelity, speed, memory, and access to text and its position. The
   result decides whether to use it or something else, such as PDFium.
3. **EPUB.** The CSS that books really use, not a whole browser. This is the
   largest step and comes last.

The program also saves a page as an image, to test and compare results, and
`cargo run --release --example speed -- comic.cbz` measures the speed.

## Hanni

Hanni runs its helpers as separate programs, so each format can move to Minji on
its own. A helper is replaced only once Minji matches it with the same books.

Hanni is GPL-3.0-or-later and Minji is MPL-2.0. Moving code from Hanni into Minji
needs the agreement of whoever wrote it.
