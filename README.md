# Minji

An engine, written in Rust, that opens and draws PDF, EPUB and comic files the
same way on Linux, Windows and macOS. It is being built for
[Hanni](https://github.com/Suprimir/hanni), and other programs can use it too.

**Experimental.** Today Minji recognizes the type of a file and draws CBZ comics
with PNG, JPEG, WebP and GIF pages. It cannot draw PDF, EPUB or CBR files yet.

```sh
cargo run --release -- comic.cbz             # title, author and pages
cargo run --release -- comic.cbz 1 cover.png # save a page as an image
```

See the [plan](docs/plan.md) for what comes next.

## License

[Mozilla Public License 2.0](LICENSE). Any program can use Minji, but changes to
Minji's own files must be shared when they are distributed.
