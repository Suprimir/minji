# Working on Minji

- Read `docs/plan.md` first. Update it when a decision changes.
- Every source file starts with the MPL-2.0 notice.
- Before adding a crate, check that its license is compatible with MPL-2.0 and
  GPL-3.0-or-later, and that it builds on Linux, Windows and macOS.
- Do not copy code from Hanni without checking who wrote it.
- The README must only claim what works today.

Check changes with:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```
