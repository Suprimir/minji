# Minji

An engine, written in Rust, that opens and draws PDF, EPUB and comic files the
same way on Linux, Windows and macOS. It is being built for
[Hanni](https://github.com/Suprimir/hanni), and other programs can use it too.

**Experimental.** Today Minji only recognizes the type of a file. It cannot draw
pages yet.

```sh
cargo run -- book.pdf
```

See the [plan](docs/plan.md) for what comes next.

## License

[Mozilla Public License 2.0](LICENSE). Any program can use Minji, but changes to
Minji's own files must be shared when they are distributed.
