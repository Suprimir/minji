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

1. **Comics.** CBZ and CBR are done: page order, cover, `ComicInfo.xml`, and PNG, JPEG,
   WebP and GIF, with the `zip`, `image` and `quick-xml` crates and our own WebP. A
   damaged page gives an error without hiding the others. For CBR, see step 4.

   `Comic::load` keeps a decoded page to draw it with any size, or only a part, with our
   own code in `src/resize.rs`. Pages in gray stay in gray until the end: turning them
   into color took 47 of each 56 ms. Next to the comic helper of Hanni, which uses Qt,
   on Linux and with both giving the same 1200x1000 frame:
   - Three manga in gray: 11 to 14 ms for a new page and not 14 to 17, with about 35% less
     memory. PNG in color takes a third less, JPEG up to 8% less, and WebP between the same
     and 6% more, even with a second thread for the end of its work.
   - Drawing the same page again takes the same in gray and 2 to 3 ms more in color.
   - Qt looks only at a few pixels, so the dots of a manga become squares that are not
     there. Minji looks at all: half of the error against the exact average (9 and not
     17 of 255 in the same 48 pages).
   - `page_size` reads only the start of a page, and `page_file` gives it as it is in the
     comic, to convert it.

   Tried with a prototype that speaks the protocol of the helper of Hanni, on Linux: its
   tests for comics pass, and 780 requests with three manga get the same answers, with
   less than a pixel between the places. It decodes the next page while the reader looks
   at this one, so turning takes 6 ms and not 16. Jumping and scrolling take the same.

   WebP has our own decoder, in `src/webp`, written from RFC 6386 and RFC 9649
   without copying another one. It gives the same pixels as libwebp and takes a
   little less time with one thread. It replaced `webp-turbo`, which is about
   20% faster but new and full of `unsafe` code. Ours has none: the vector
   instructions come from `fearless_simd`, which keeps it inside. In that code
   write the steps as `#[inline(always)]` functions, not as large closures, or
   they lose those instructions.
2. **PDF.** Done, and used by Hanni. See [below](#pdf).
3. **EPUB.** Done, and used by Hanni: the CSS that books really use, not a whole browser.
   See [below](#epub).
4. **CBR.** Done in `src/rar.rs`, the only file that knows about the `rars` crate, so that
   it can be replaced with our own reader when Minji is more complete.
   - `rars` (Apache-2.0) has some `unsafe`, while our code still has none, and is young: the
     version is exact. Its authors say that it does not come from the source of unRAR.
     `rar-reader`, without `unsafe`, is a port of libarchive and fails in the same places.
   - A comic of 193 pages in 13 kinds of RAR, from 1.5 to 7, solid or not, gives the same
     as in CBZ. The helper of Hanni, with libarchive, opens 7 of them. Of 323 small
     archives that come with those crates, `rars` and `unrar` agree in all but 10, most
     of them damaged.
   - In a solid one each page needs all the ones before. They are unpacked as they are
     needed and kept, up to 1 GiB: going from the start to the end of that comic takes
     0.7 to 0.8 s once.
   - The prototype passes the tests of Hanni with both formats and without libarchive.
   - Not supported: passwords and comics in several parts, which give an error.
   - Still missing: trying comics made with WinRAR by other people.

Hanni uses Minji for all of them, without Qt WebEngine, Poppler nor libarchive.

For 0.1, keep the PDF names and link fields used by Hanni. Convert errors from ZIP,
RAR and image decoders privately so that replacing a decoder does not affect callers.
`tests/api.rs` checks thread support and invalid positions and sizes from a caller's
point of view. The release destination is still open.

What makes a file for the user, such as converting a book to PDF, belongs in Hanni. Minji
could say what each page has, with its letters and their places, so that Hanni writes it.

The program also saves a page as an image, to test and compare results, and
`cargo run --release --example speed -- FILE` measures the speed.

## PDF

The candidate is [hayro](https://crates.io/crates/hayro) 0.10: Rust, Apache-2.0
OR MIT, almost no `unsafe` of its own, and it reports each glyph with its
position and Unicode text. It does not search, select or group words; that part
is ours. Its own documentation warns that some files still take too much time or
memory.

Each phase is one pull request and ends with results to review.

1. **Trial.** Outside of the library, draw the same files with hayro and Poppler
   at the same size, one thread each. Files: ours and public domain, with text,
   scans (JPEG, JPEG 2000, JBIG2, CCITT), fonts that are not embedded, Chinese,
   Japanese, Arabic, rotated pages, transparency, forms, and damaged files.
   Continue with hayro if:
   - no page loses content or becomes unreadable;
   - the median page takes no longer than with Poppler, and the slowest ones are
     explained;
   - normal files stay below the memory of Poppler plus 50%;
   - the text of each page has the same words as with Poppler.

   If not, the same trial with PDFium. It is mature, but it is C++, so it adds a
   binary for each system. Minji is experimental, so this choice is not final:
   keep the library behind our own types, to be able to try another one or our
   own code later.
   **Result: continue with hayro.** Measured with 22 files, up to 60 pages of
   each, 1000 pixels wide. Its median time was between 1.05 and 0.12 times that
   of Poppler, and its memory at most 11% more. The pages looked the same except
   for three things. Chinese, Japanese and Korean without an embedded font came
   out almost empty: hayro has no font for them, and draws them well when given
   one of the system. Other fonts that are not embedded, such as Georgia, get a
   less similar replacement. CMYK photos have slightly different colors.
   The letters were the same, but grouping them in words is ours. Of
   6000 damaged files, 10 went over 1.5 GB or 20 seconds or panicked, against 2
   with Poppler, so the separate process stays necessary. Phase 5 improves this.
2. **Drawing.** Done: open from memory or with a password, page count, size,
   title and author; draw a page at any scale, or only a part of it, which
   zooming needs. Chinese, Japanese and Korean without an embedded font use one
   of the system, found with `fontdb`. A panic inside hayro becomes an error.
   Comics and PDF do not share a type yet: a comic page has a fixed size and a
   PDF one needs a scale. Decide it when EPUB adds a third case.
3. **Text.** Done, in `src/pdf/text.rs`: words and their place, search, and the
   rectangles of a selection that can start at any letter. Search ignores
   capitals, accents, line breaks and the hyphens at the end of a line.
   - The order is that of the document, as browsers do, not one guessed from the
     page. Tables and side notes can come in a different order than with Poppler.
   - The distance that separates two words depends on the line, because scans,
     LaTeX and titles with separated letters need different ones.
   - Hebrew and Arabic are put in reading order; Poppler gives them backwards.
   - Compared with Poppler in the same files, the letters are the same in all but
     math, where Minji reads signs that Poppler does not. Words differ mostly
     where Poppler separates small capitals and indices: "S ECTION", "x 2".
   - 6000 damaged files gave no panic and stayed below 20 seconds and 1.5 GB.
4. **Navigation.** Done, in `src/pdf/navigation.rs`: contents with their levels,
   and links with their areas, to a place of the document or to an `http`,
   `https` or `mailto` address. Minji only says where they go. It never opens an
   address, and it ignores links to files, programs, scripts and other documents.
   Contents and links are the same as with Poppler in our files, except those
   that are ignored on purpose.
5. **Resistance.** Done, in `src/pdf/check.rs`. hayro cannot be stopped once it
   starts, so Minji looks at each page before. A quick look finds huge numbers,
   parts inside other parts, and streams or images that take too much memory.
   Only a suspicious page is then rehearsed: hayro goes through it, but Minji
   counts the work instead of drawing, and stops at a limit.
   - Of 12000 damaged files, none crashed, went over 1.5 GB or took more than 20
     seconds. Before, 10 of each 6000 did.
   - About 35 of each 6000 now give an error where a page, often wrong, was drawn
     before: they draw something billions of times larger than the page.
   - Files made to attack still find other ways, such as a color function with
     thousands of steps. The separate process stays necessary.
6. **Hanni.** Replace its Poppler helper, in Hanni and with its own review.
   Tried with a prototype that speaks the protocol of that helper: Hanni does not
   notice the change, its tests pass, and Minji needs no new functions.
   - Turning to a page takes between a third and three quarters of the time in
     seven of eight files, and the same in the other. Memory is lower in seven.
     Reading all the text is faster in some files and slower in others.
   - Highlights: about two of three positions would move. Looking for the text of
     the highlight finds 98% of the words of a paragraph, but the wrong copy of one
     in eight single words. The place on the page keeps practically all.
   - So Hanni first saves the place of each highlight, with Poppler still there,
     then changes the helper, and then removes Poppler.
   - Only tried on Linux. Windows and macOS need their own memory limit.

Known risks:

- **Time and memory.** A library cannot stop itself safely. Hanni must keep
  drawing PDF in a separate process with a time and memory limit, as it does now.
- **Saved highlights.** Hanni stores them as positions in the text that Poppler
  gives. Different words or order would move them. Phase 6 saves their place on
  the page before replacing anything.
- **Fonts that are not embedded.** The result depends on the replacement; the
  trial decides if those inside hayro are enough.

## EPUB

Hanni shows EPUB with Qt WebEngine, which is Chromium. Minji needs four parts:
opening the book, applying its CSS, placing everything, and cutting it in pages.

**What books use.** Counted in 35 books: 33 public ones and 2 recent novels.
Almost all is margins, fonts, alignment, colors and borders. About a third use
`float`, half use tables, one uses `flex` or `grid`, and
one has MathML.

**Trial.** The largest chapter of 19 books, 800 pixels wide, against the engine
that Hanni uses today.

- [Blitz](https://github.com/DioxusLabs/blitz) 0.3 beta, MIT OR Apache-2.0, uses the
  CSS engine of Firefox. In 16 chapters at least 90% of the line breaks compared
  were those of Chromium, and in 14 of them all were. The other three are Arabic,
  where the comparison was not reliable, vertical Japanese, and a book with a fixed
  design whose words could not be compared.
- Opening a chapter took 147 ms (median), some 40 ms more to paint it, and 48 MB.
  The present helper takes 1.7 seconds, with starting and reading the book
  included, and 390 MB.
- Blitz does not cut in pages. Cutting between lines, outside of it, gave as many
  pages as Chromium in 11 of 15 chapters and one less in the others.
- It lacks `::first-letter`, used for large initials (Minji adds it), `hyphens`, page breaks,
  MathML and correct ruby.
- Of 19 hostile files, 14 were drawn and 5 ended by time, memory or a stack
  overflow, which cannot be caught. The separate process stays necessary.
- Rito does nearly the same, but AGPL-3.0 does not fit. chapbook fits, but one
  person makes it and it lays out a smaller part of CSS.

**Decision: use Blitz behind our own types, and do the pages ourselves.** Our own
layout would take far longer to match these results. The costs: it is a beta, so
its version is fixed; it adds about 290 crates and 20 MB to the program; and those
crates have `unsafe` code, though ours still has none.

Each phase is one pull request and ends with results to review.

1. **Opening.** Done, in `src/epub`: the package, order of reading, contents,
   cover, title, author, links between chapters, and hidden (obfuscated) fonts. EPUB
   2 and 3. A book with DRM gives an error.
   - In 37 books the chapters and contents are the same as in a separate reading
     with the parsers of Python. Each opens in 16 ms or less.
   - Of 6000 damaged books, none panicked, went over 1 GB or took 10 seconds.
2. **Drawing a chapter.** Done, in `src/epub/chapter.rs`: Blitz inside, with only the
   files of the book, never the network nor other files. Large initials. Size of
   letter, with or without serifs, margins and colors that the reader chooses.
   - Of the 19 chapters of the trial, 14 have the height of Chromium within 0.6% and
     one within 5%. A short one has its text in the same rows. Arabic is 12% shorter
     (only for its font, see below),
     vertical Japanese is wrong, and the book with a fixed design comes out blank.
   - Opening a chapter takes 141 ms (median), painting it 27 ms and changing its
     size 2 ms, with 59 MB. A chapter of 89,000 pixels takes 0.8 seconds.
   - The 3171 chapters of 33 public books are drawn without errors, except the 13 of
     the book with a fixed design, which are blank.
   - The program grows from 13 to 38 MB.
3. **Pages.** Done, in `src/epub/pages.rs`: cuts between lines, the breaks that the
   book asks for, no lonely lines, titles with their text, and pictures that fit. For
   continuous reading, any part of the strip can be drawn.
   - Of the 19 chapters of the trial, 12 have as many pages as in Hanni today. Three
     have more because Hanni ignores the breaks of the book; without them, the
     difference is one page at most. The other four differ by 1 to 3 pages: a
     technical specification, Arabic, vertical Japanese and a fixed design.
   - In 1557 chapters of 33 public books, with 11,926 pages, the pages show the same as
     the strip except in 11. Four are of a book with a fixed design; in the others only
     small parts of borders or backgrounds changed in those that were looked at.
   - Placing and cutting again takes 0.1 to 8 ms, and drawing a page some 10 ms.
   - A box with a large space inside can lose its lower border at the end of a page.
4. **Text.** Done, in `src/epub/text.rs`: search, selection, copying, highlights,
   links, and places that can be saved and do not change with the layout. They count
   all the text of the body, in UTF-16 if asked, as Hanni saves them.
   - Of the 34,929 words that Chromium placed in 19 chapters, Minji finds all of them
     from the number that Chromium gives, except the 140 of the book with a fixed
     design. In 14 chapters at least 97% start within 3 pixels of the same place, and
     one more has 94%. The others are Arabic, vertical Japanese, the fixed design and
     a book whose hidden fonts Chromium does not show.
   - Searching in a chapter of 320,000 letters takes 8 ms.
   - Hanni also saves places by the number of a picture; `pictures` gives them in the
     same order.
5. **Resistance.** Done, in `src/epub/limits.rs`: limits of depth, elements, text,
   words, shadows, rules and pixels, before Blitz or before drawing. A chapter over
   them gives an error. A picture or a style sheet over them is left out, so the text
   can be read. WebP pictures are drawn now too.
   - Of 6000 books with damaged chapters, styles, fonts and pictures, none crashed,
     went over 2 GB or took 30 seconds for six chapters. Of 84 chapters made to
     attack, none crashed or needed 1 GB, and the slowest took 12 seconds.
     Before, some never ended and others filled the stack or the memory.
   - The pages of the public books are the same as before the limits.
   - A chapter can have 64 levels; the deepest found has 24. With 100, the smallest
     stack of a main thread, that of Windows, overflowed.
   - The separate process stays necessary: some chapters still take seconds.
6. **What is left**, in several pull requests:
   - **Fixed design and vector pictures.** Done, in `src/epub/chapter.rs` and
     `src/epub/drawing.rs`. A page with a fixed design has the size that the book says,
     is fitted to the layout, and does not take the style of the reader. The text inside
     of SVG pictures can be found, selected and highlighted.
     - SVG pictures were not drawn at all until now, because a feature of `blitz-paint`
       was missing. They are the covers of most Gutenberg books and all the formulas of
       one of them. They have limits of their own.
     - In 29 pages of three books, against Chromium with the same size, less than 0.7%
       of the pixels are clearly different.
     - Of 4000 more damaged books, none crashed or took 30 seconds. Masks inside of
       masks could still take 37 seconds to be refused. See the next step.
     - Two pages side by side are left to the program that shows them.
   - **Hyphens.** Done, in `src/epub/hyphens.rs`, with the patterns of `hypher`. Words
     are cut where the book asks for it, or in all the text if the reader does, which
     Hanni does not offer today. The hyphen goes just outside of the margin, so the
     letters stay aligned. The text and its saved places do not change.
     - None of the books measured asks for it in its paragraphs, so what matters is the
       choice of the reader. With it, Don Quixote takes 2565 narrow pages, not 2636.
     - Dutch, Russian, Swedish, Greek, Turkish, Ukrainian, Catalan and others are left
       out: the license of their patterns, LPPL, does not go with the GPL. Hungarian is
       left out too, by the version of its license and its size.
     - A style sheet with a quote that was not closed could still take forever. It now
       counts as what it is.
   - **Ruby and vertical text.** Done, in `src/epub/ruby.rs` and `src/epub/vertical.rs`.
     The small readings of Japanese are drawn over their letters, and a book that asks
     for it is read from top to bottom, with its lines from right to left. Search,
     selection, highlights, links and saved places work in both.
     - Blitz places vertical boxes well but draws their text wrong, so Minji draws it.
       The pages are turned inside, and what is public has the places of the image. The
       strip of such a chapter is its pages, one under another.
     - The readings are part of the text, so the saved places stay the same, but they
       are not copied, and searching for them does not give a place.
     - A vertical chapter of 45 pages opens in 45 ms. It took 1.2 seconds before the
       change in the fonts, below.
     - Vertical text from left to right, as in
       Mongolian, and a vertical box inside of a horizontal chapter are drawn
       horizontal.
   - **Formulas.** Done, in `src/epub/math.rs`. Blitz writes and measures each letter of
     a MathML formula, and Minji puts it in its place and draws fractions, roots and tall
     brackets. The letters stay in the text, so they can be found and highlighted. A
     formula that is too wide is made smaller, down to half.
     - Tried with the 10,281 formulas of one book, looking at some of its pages, and
       with a chapter made for it, next to Chromium. The text and its saved places are
       the same as before.
     - Not done: formulas inside of vertical text, letters of other styles (such as
       double-struck, shown in bold), and cutting a formula in several lines.
     - A formula with 60,000 letters takes 7 seconds. The slowest chapter of the book
       takes 1.1.
   - **Fonts.** In `src/epub/fonts.rs`. When a book said its language, the system was
     asked for a font for each piece of text. Asking once before, all the chapters of 33
     public books open in 34 seconds and not in 235, with the same pages.
7. **Slow and damaged books.** Done, in `src/epub/dom.rs`, `src/epub/references.rs` and
   `src/epub/fonts.rs`. The slowest of 161 chapters made to attack took 40 seconds and now
   takes 7. All together they took 204 seconds and now 84.
   - Finding elements with Blitz takes a time that grows with the square of how many are
     together, so Minji goes through them itself: 50,000 `float` boxes open in 1.4 seconds
     and not in 25.
   - The parts of an SVG picture are counted before reading it, as many times as they are
     used. One that would never end is left out and the rest of the chapter can be read.
   - A letter that cannot be drawn is left out, not the whole page. Of 6000 damaged fonts,
     214 gave an error before and now none.
   - The 3171 chapters of the public books, with two styles, give the same in
     their first 40 pages.
   - Of 4000 more damaged books, none crashed or took more than 6 seconds. In 9 of them
     Blitz failed to place a chapter, which gives an error.
   - Still slow: thousands of readings (`<ruby>`) in one paragraph, up to 7 seconds, and
     formulas with 60,000 letters, 4.
8. **Arabic and Hebrew.** Done, in `src/epub/direction.rs`. Blitz only looked at the
   direction of whole paragraphs. Now a part of a line can have its own (`dir`, `bdi` and
   `bdo`), and `dir="auto"` follows the first letter.
   - The 12% of difference with Chromium was only the font chosen for the spaces and
     signs. With the same one, all the 4751 words of the chapter are in the same place.
     With five other fonts, from 98% to 100%.
   - In a book in Arabic and another in Hebrew, touching the middle of a word finds it in
     15,187 of 15,211. The others have a sign there, as the Hebrew abbreviations with `"`.
   - The direction that a style sheet gives to a part of a line (`unicode-bidi`) is not
     followed. None of 36 books uses it.
9. **Frames inside of a line.** Done, in `src/epub/frames.rs`. Blitz leaves out the
   margins, borders and padding of a part of a line, such as the frame around some words,
   the number of a verse or its space at the left. Minji adds an empty box at each end,
   which is not part of the text, and draws the borders and the rest of the background.
   - In the first 40 pages of each chapter, 9 of 33 books change. The others give the same.
   - Against Chromium with the same font, in 13 of 14 chapters made for it all the words
     are in the same place. The other has an element with only a space.
   - In a chapter of The Waste Land, 99.8% of the words are now at the same distance from
     the side, and not 88%.
   - All the chapters of the book with most of them, 2014 with two styles, open in 32
     seconds and not in 27.
   - Not done: a paragraph with more than 6000 elements in its lines stays as before, the
     borders are not drawn in vertical text, and in an English paragraph marked as Arabic
     the space can go to the other side.
10. **Emphasis signs.** Done, in `src/epub/emphasis.rs`: the dots, circles, triangles or
    drops next to each letter that Japanese and Chinese use as others use italics, over or
    under horizontal text and at the side of vertical text. The styles already knew them,
    but it had to be turned on, also for the names with `-epub-` that books use.
    - Of 33 public books only one uses them, and only its pages change.
    - A line with little space can have them very close to the one above. Letters with a
      reading over them have no sign at that side.
11. **Tables.** Done, in `src/epub/tables.rs`. Blitz leaves out the titles, and draws the
    borders that cells share as those of the first cell.
    - The title goes above or below its table, and in the same page. It is placed apart,
      in a space made for it, so the styles of the book still find it.
    - Shared borders are chosen one by one, do not go through cells of several rows or
      columns, and have the color and kind that the book says. In vertical text they stay
      as Blitz draws them.
    - `border="1"` works, and also widths that are a part of the table, if a cell of the
      first row can take them.
    - In the first 40 pages of each chapter, 6 of 33 books change. They open in the same
      time.
    - Not done: the exact width of each column, which can be some pixels away from that of
      Chromium, and the borders of `col`.
12. **Letters and text of the styles.** Done, in `src/epub/letters.rs`,
    `src/epub/generated.rs` and `src/epub/vertical.rs`.
    - Small capitals are those of the font or, if it has none, the large letters with less
      size. Such words are not cut with hyphens.
    - Tabs go to their stops, and are not drawn as a box.
    - Bold text is seen even if the font only has the usual letters.
    - Counters (`Chapter IV`), the quotes of each language and any other text that a style
      adds inside of another element of the line, which was lost: in one index, the commas
      between its pages. That last text has the look of its element and not one of its own.
    - After changing something, Blitz could move what is next to a `float`. It now places
      the whole chapter again if there is any.
    - In the first 40 pages of each chapter, 6 of 33 books change.
    - A book with thousands of small capitals opens in 8% more time. The others need up to
      4% more.
    - Not done: the margins of the text that a style adds.
13. **Hanni.** Replace its helper, in Hanni and with its own review. Qt also creates
    PDF there, so it does not disappear with this step alone.
    Tried with a prototype that speaks the protocol of that helper, only on Linux:
    - The tests that Hanni has for reading, continuous reading and thumbnails pass. One
      asks for exactly the same pixels after moving, and one or two change by 1 of 255.
    - Saved places: the text of 3242 of 3256 chapters is the same letter by letter. Of the
      other 14, 13 have `CDATA` blocks, which Hanni does not count, and in one Chromium
      counts a line break twice.
    - In eight books, the first page takes 50 to 135 ms and not 446 to 1460, and memory is
      36 to 144 MB and not 196 to 295. Turning pages is faster in all. Changing the size of
      the letter is slower in four, by 12 to 25 ms.
    - Minji needed two changes: the space between paragraphs that the reader chooses, and
      large initials that do not push the lines around them.

## Hanni

Hanni runs its helpers as separate programs, so each format can move to Minji on
its own. A helper is replaced only once Minji matches it with the same books.

Hanni is GPL-3.0-or-later and Minji is MPL-2.0. Moving code from Hanni into Minji
needs the agreement of whoever wrote it.
