# Changes

## 0.1.0 (unreleased)

The first version. Minji draws:

- **PDF**: pages or parts of them at any size, their text with search and selection,
  contents, links and passwords.
- **EPUB**: chapters in pages or as one long strip, with the design of the book or the
  letter and colors of the reader. Also search, selection, highlights, links, contents
  and cover. It places tables, pages with a fixed design, formulas, Hebrew and Arabic, and
  Japanese from top to bottom.
- **CBZ and CBR**: pages in PNG, JPEG, WebP and GIF at any size.

What is known to fail:

- In EPUB, text in columns comes out as one, small shifts inside a line are ignored, and
  pieces of vertical text inside a horizontal page are horizontal. Books with DRM do not open.
- Comics with a password or in several parts do not open.
- Some CMYK colors of a PDF, and the letters that it does not include, are a little
  different from those of other readers.

For programs that used Minji before this version:

- `Error` no longer implements `From` for errors from `image`, `zip` and `rars`.
- PDF rendering returns `Error::InvalidLayout` for non-finite or non-positive
  scales and for areas with zero width or height.
- Copying EPUB text up to `usize::MAX` now stops at the end without overflowing.
