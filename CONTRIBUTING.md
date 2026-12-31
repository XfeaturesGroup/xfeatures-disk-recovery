# Contributing

## The one rule

Nothing in this project may write to a searched disk. A change that opens a device for writing, or saves something without going through `guard.rs`, will not be merged, however useful it is.

## Layout

| Folder | What is there |
|---|---|
| `crates/xfdr-core` | the engine: disks, images, file systems, search by content, saving |
| `crates/xfdr` | the program: command line, terminal interface, web server |
| `web` | what the window and the browser show: React and TypeScript, plain CSS; it is built into `crates/xfdr/assets/web` |
| `scripts` | test images and lists of licenses |

## Working on it

```sh
cargo test                                    # everything, about ten seconds
cargo clippy --all-targets -- -D warnings
cargo fmt
```

The web interface:

```sh
cd web
npm ci
npm run dev        # with `xfdr ui --no-open` running: open its link with port 5175 instead of 7878
npm run build      # commit the result in crates/xfdr/assets/web together with the source
```

`scripts/third_party.py` writes the list of licenses anew when a dependency changes.

The Linux build from any system, without a C compiler:

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
```

Dependencies that need a C compiler are not accepted: the program has to stay one file that starts from a rescue USB stick. The only foreign part is the loader of WebView2, which Microsoft gives out compiled; it is in the Windows build alone.

## Tests

- **File systems.** The images in `crates/xfdr-core/tests/fixtures` were written and emptied by the real drivers, and the lists next to them hold the SHA-256 of every file. `scripts/make-test-images.sh` makes them again; it needs Linux and root.
- **Damage.** `tests/damage.rs` breaks these images at random. A search must end with an answer, not with a panic or an endless loop. A longer run: `XFDR_ROUNDS=100 cargo test --release -p xfdr-core --test damage`.
- **The program itself.** `crates/xfdr/tests/cli.rs` runs it as people do.

Work on images, not on your own disks. A new format or file system comes with a test on a file made by a real program.

## Texts

| Where | English and Russian | Other languages |
|---|---|---|
| the window | `web/src/words/en.ts`, `ru.ts` | a file for each, such as `de.ts` |
| the engine: errors, the log, reports | `text!("…", "…")` in the code | `crates/xfdr-core/src/phrases.txt` |
| the terminal | `tr("…", "…")` in the code | none, it speaks English |

The window and the terminal use the same words for the same things. Only plain `{}` are filled inside `text!`. Say what happened and what to do next, in short plain words.

To correct a translation, change the line and nothing else. One more language is a file like `de.ts`, a line in `web/src/words/index.ts` and in `text.rs`, and lines in `phrases.txt`: the compiler and `cargo test` name every phrase that is missing.

## A release

1. Describe the version in [CHANGELOG](CHANGELOG.md) and raise `version` in `Cargo.toml`.
2. Push, and wait until `ci` is green for that commit.
3. Push a tag with the same number, like `v0.1.0`. GitHub builds both programs and puts them into a draft.
4. Download the files from the draft, try them, publish it.
