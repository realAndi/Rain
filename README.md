# Rain

A terminal for macOS built on [Ghostty](https://ghostty.org)'s engine, with the
parts of Warp that make a shell nicer to use: every command in its own block, a
real text editor for typing, and suggestions that know what you do.

It is written in Rust. Ghostty's `libghostty-vt` does the terminal emulation and
[GPUI](https://gpui.rs), the toolkit behind Zed, draws on the GPU.

## Build it

You need Xcode and [rustup](https://rustup.rs). The right Rust version installs
itself, and `setup.sh` downloads Ghostty's official library and checks its hash.

```sh
./scripts/setup.sh           # once
cargo run --release          # try it
./scripts/bundle.sh          # make dist/Rain.app
```

macOS ties permissions, such as access to your Documents folder, to an app's
signature. If you have a Developer ID or Apple Development certificate,
`bundle.sh` signs with it, and macOS asks once. Without one, it asks again after
every build. To never be asked about files, give Rain Full Disk Access in System
Settings, under Privacy & Security. Programs you run in Rain get it too.

## Using it

| Key | What it does |
| --- | --- |
| `⇥` | Accept the suggestion. With none showing, complete the word |
| `⌥→` | Accept one word of the suggestion |
| `⌃Space` | Open the completion menu |
| `↑` `↓` | Go through past commands that start with what you typed |
| `⌃R` | Search history |
| `⌘F` | Search output. `⏎` goes up a match, `⇧⏎` down |
| `⌘D` `⌘⇧D` | Split right, split down |
| `⌘⌥` arrows | Go to the pane on that side. `⌘⌃` arrows resize it |
| `⌘⇧⏎` | Show only this pane, or all of them again |
| `⌘W` | Close the pane |
| `⌘T` | New tab |
| `⌘1` to `⌘8`, `⌘9` | Go to that tab, or to the last one |
| `⌘⇧[` `⌘⇧]` | Previous tab, next tab. `⌃⇥` works too |
| `⇧⏎` | New line |
| `⌘⇧P` | Everything else, by name |
| `⌘⇧T` | Try on themes |
| `⌘,` | Open the settings |
| `⌘⌥-` `⌘⌥=` | Make the window more or less transparent |
| `⌘↑` `⌘↓` | Select a block. `⌘C` copies its output |
| `⌘K` | Clear |
| `⌘`-click | Open a link |

**Suggestions** come from your history. They favour what you ran in this
directory, what usually follows the last command, and what worked. Paths that
don't exist here are left out. A command that starts with a space is not saved.

**Completions** come from Rain, from your project (branches, changed files,
package scripts, make targets) and from zsh itself: Rain keeps a hidden zsh and
asks it what Tab would offer, so every completion you have installed works.

**Images** work with the Kitty, iTerm2 and Sixel protocols. Ghostty's engine
only knows the first, so Rain translates the other two.

**Standard mode** is an ordinary terminal with your shell's own prompt instead of
blocks and the input bar. Suggestions, predictions and the completion menu work
there too, in zsh and bash. When Rain has nothing to complete, the shell gets the
Tab. Other keys, such as `↑` and `⌃R`, are the shell's own. To switch, use "Type
commands in" under Typing in the settings. Open tabs follow at their next prompt.

**Memory** stays small because each tab or split keeps its last 10,000 lines.
"Lines kept" under Terminal in the settings changes that. Long output is cut off
at the top while it runs, and older commands go as a whole.

The input bar can be a floating bubble or a plain strip under a line.

**Windows** open with the size and place of the last one you moved or resized.

**Tabs** are in a row below the title and share it equally. With only one, the
row is hidden. Their movement follows "Reduce motion" in macOS's settings.

**Searching** covers every block in the pane, or only the selected one. It starts
at the newest match and keeps up with commands that are still printing.

## Settings

`⌘,` opens the settings in a tab. Changes apply right away, and a sample at the
top shows what they do to the theme, font and cursor. They are saved in
`~/.config/rain/config.toml`, which explains every setting and keeps your
comments. You can edit that file too, and have to for shortcuts and environment
variables. Rain applies it when you save. Themes are found in:

- `~/.config/rain/themes`, in Ghostty's format, plus an optional `accent` colour
- your Ghostty themes, including the ones Ghostty ships
- your Warp themes in `~/.warp/themes`
- the 17 built into Rain. Six are its own: Rain, Rain Blue and Rain Cherry, each
  with a light partner called Day

The list (`⌘⇧T`) leaves out those of Ghostty's themes that look the same as
another one. They still work if you name them in the settings file.

The window is slightly see-through, and its panels are Liquid Glass on macOS 26
and later. `opacity`, `blur` and `glass` under `[window]` change that. Rain turns
solid when macOS is set to reduce transparency.

## How it fits together

| Crate | Job |
| --- | --- |
| `rain-term` | The engine: Ghostty's terminal, the pty, blocks, image protocols, key encoding |
| `rain-suggest` | History, suggestions, completion, the shell lexer |
| `rain-theme` | Settings and themes |
| `rain` | The app |

Rain starts your shell with a small script that reports when a command starts and
ends (`assets/shell`). Each command gets a Ghostty terminal of its own, and
finished ones that scroll away are packed down to a few kilobytes. The reports
carry a secret token, so nothing a program prints can fake a block.

In standard mode the shell keeps its own line editor. zsh tells Rain what is on
the line each time it draws it, and lets Rain change it. bash can't, so Rain reads
the line from the screen, starting where the prompt ends.

## Working on it

```sh
cargo test --workspace       # includes tests against real zsh and bash
cargo clippy --workspace --all-targets
```

To check the interface without clicking, build with `--features driver`. It plays
a script in a hidden window and saves screenshots; see `crates/rain/src/driver.rs`.
Glass and blur are drawn by macOS, so checking those takes `RAIN_AT` and a real
screen capture.

## Not there yet

- fish and other shells run as a plain terminal, without blocks or suggestions
- Linux and Windows
- Animated GIFs through the iTerm2 protocol show their first frame
- Notarising, needed to run on someone else's Mac without a warning

## Credits

Rain stands on the work of others:

- [Ghostty](https://github.com/ghostty-org/ghostty) by Mitchell Hashimoto and
  contributors. Its library `libghostty-vt` is Rain's terminal.
- [libghostty-rs](https://github.com/uzaaft/libghostty-rs) by Uzair Aftab and Leah
  Amelia Chen, which makes that library usable from Rust
- [GPUI](https://gpui.rs) by Zed Industries, which draws the interface
- [iTerm2-Color-Schemes](https://github.com/mbadolato/iTerm2-Color-Schemes) by Mark
  Badolato and contributors, where the built-in themes come from, except Rain's own
- [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) and
  [Nerd Fonts](https://github.com/ryanoasis/nerd-fonts), the fonts it comes with
- [zsh-capture-completion](https://github.com/Valodim/zsh-capture-completion) by
  Vincent Breitmoser, which Rain's completion helper for zsh is based on
- [Warp](https://www.warp.dev), which inspired the blocks and the input bar

Rain is an independent project. It is not affiliated with or endorsed by Ghostty,
Zed or Warp.

## Author

Made by Andi. More at [reallyitsandi.com](https://reallyitsandi.com).

## License

Rain is available under the [MIT License](LICENSE). What it is built from has
licenses of its own, listed in [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt).
`scripts/licenses.py` writes that list, and `bundle.sh` puts it in the app.
