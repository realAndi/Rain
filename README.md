<img src="assets/icon/Rain.png" width="128" alt="Rain's icon: a blue drop with a prompt in it">

# Rain

A terminal for macOS built on [Ghostty](https://ghostty.org)'s engine, with the
parts of Warp that make a shell nicer to use: every command in its own block, a
real text editor for typing, and suggestions that know what you do.

It is written in Rust. Ghostty's `libghostty-vt` does the terminal emulation and
[GPUI](https://gpui.rs), the toolkit behind Zed, draws on the GPU.

## Install it

Download the app from [Releases](https://github.com/realAndi/Rain/releases), unzip
it and move it to your Applications folder. It needs a Mac with Apple silicon.

The app is signed but not notarised by Apple yet, so macOS stops it the first
time. Open System Settings, go to Privacy & Security, and choose Open Anyway.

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
| `⌘A` | Select what you typed. With nothing typed, all commands and their output |
| `⌘⌫` `⌘⌦` | Delete the line, or the rest of it |
| `⌘←` `⌘→` | Go to the start or end of the line. `⌥←` `⌥→` go by word |
| `⌘End` `⌘Home` | Go to the latest output, or to the oldest. So do `⌘↓` `⌘↑` in standard mode |
| `⌘K` | Clear |
| Click | Open a web link. `⌘`-click opens any link, also in programs that use the mouse |
| Right-click | Copy, paste, and open or copy a link |

**Suggestions** come from your history. They favour what you ran in this
directory, what usually follows the last command, and what worked. Paths that
don't exist here are left out. A command that starts with a space is not saved.

**Completions** come from Rain, from your project (branches, changed files,
package scripts, make targets) and from zsh itself: Rain keeps a hidden zsh and
asks it what Tab would offer, so every completion you have installed works.

**Scrolling** up keeps your place while a command goes on printing. The button at the
bottom, or typing, takes you back to the latest output, and Rain stays with it from
there. Moving up by a line or two, as a touch of the trackpad does, doesn't count.
The bar on the right can be dragged.

**Links** are underlined while the pointer is on them, if a click would open them.
Without `⌘` those are web links only, because others can start an app. Dragging over
a link selects its text.

**Copying** says "Copied" at the bottom of the pane for a moment, however you do it.

**Images** work with the Kitty, iTerm2 and Sixel protocols. Ghostty's engine
only knows the first, so Rain translates the other two.

**Standard mode** is an ordinary terminal with your shell's own prompt instead of
blocks and the input bar. Suggestions, predictions and the completion menu work
there too, in zsh and bash. When Rain has nothing to complete, the shell gets the
Tab. The keys that Mac apps edit a line with work there and in programs, `⌘Z` only at
the prompt. Other keys, such as `↑` and `⌃R`, are the shell's own. `[keys]` in the settings
file changes Rain's keys here too, and `"none"` leaves one to the shell. To switch, use "Type
commands in" under Typing in the settings. Open tabs follow at their next prompt.

**Memory** stays small because each tab or split keeps its last 10,000 lines.
"Lines kept" under Terminal in the settings changes that. After two seconds without
output, what has scrolled away is packed. Long output is cut off at the top while it
runs, and older commands go as a whole. Pictures get up to
256 MB in each tab or split. After that, the oldest ones make room and leave
their rows blank.

The input bar can be a floating bubble or a plain strip under a line.

**Files** you drop on a pane have their paths typed there, quoted for the shell.
That works in the input bar, at your shell's own prompt and in programs.

**Closing** something that is still running asks first, however you do it: a
pane, a tab, a window, or quitting Rain. A shell at its prompt just closes.

**Passwords** are safe from other apps as you type them: while a program in front
asks for one, Rain shows a lock and turns on macOS's secure keyboard entry. That
also stops text expanders and other apps' shortcuts for that moment. "Protect
passwords" under Terminal in the settings turns it off.

**The bell** marks a program's tab when you aren't looking at it. If Rain isn't in
front, its icon in the Dock jumps once too. Going to the tab takes the mark away.

**Windows** open with the size and place of the last one you moved or resized.

**Starting again** brings back the windows that were open when you quit, with
their tabs, splits and directories. The shells are new: no output comes back, and
no command runs again. Started from a shell, as with `cargo run`, Rain opens only
that shell's directory and keeps the rest for the next ordinary start. "Reopen
tabs" and "Ask before closing" in the settings turn these two off.

**Updates** come from this project's [releases](https://github.com/realAndi/Rain/releases).
Rain looks for one when it starts and every six hours, and downloads it. It uses
only what is signed by Rain's author and newer than what you have. A button in the
title bar restarts Rain with it, and otherwise it takes over when you quit: Rain
never restarts by itself. "Automatic updates" in the settings turns this off, and
"Check for Updates…" in the menu looks right away. Your own builds stay as they
are, and version 0.1.0 can't update itself yet.

**Tabs** are in a row below the title and share it equally. With only one, the
row is hidden. Drag one to move it. Their movement follows "Reduce motion" in
macOS's settings.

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

**Colours** of any theme can be changed. "Customise" under Theme in the settings lists
every part of it, from the background to the 16 colours that programs use, and so
does `⌘⏎` in the list of themes. Click a part, then use the picker or type a code.
Your changes are kept for each theme, under `[colors]` in the settings file. The
theme's own file stays as it is, and "Reset" goes back to it.

The list (`⌘⇧T`) leaves out those of Ghostty's themes that look the same as
another one. They still work if you name them in the settings file.

The window is slightly see-through, and its panels are Liquid Glass on macOS 26
and later. `opacity`, `blur` and `glass` under `[window]` change that. `blur` is an
amount from 0 to 1; `true` and `false` from before still work. Rain turns solid
when macOS is set to reduce transparency.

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

To see how fast Rain draws, run `cargo run --release --features bench`. It times
frames and a flood of output in a hidden window; see `crates/rain/src/bench.rs`.

GitHub runs the tests and builds the app after every push.

### Making a release

1. Raise the version in `Cargo.toml` and run `cargo check`, which updates
   `Cargo.lock`. Commit both. The text below the commit's title becomes the text
   of the release.
2. `git tag v0.3.0 && git push origin main v0.3.0`, with that version
3. `./scripts/release.sh v0.3.0`

The script tests, builds, signs and publishes a fresh copy of the tag, and every
Rain updates itself to it. It needs the [GitHub CLI](https://cli.github.com) and,
in your keychain, a Developer ID Application certificate from the team that
`assets/signed-by-rain.req` names. Releases aren't made on GitHub, so that the key
to sign them stays on one Mac: getting into the GitHub account isn't enough to
send out an update.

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
