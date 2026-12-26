#!/usr/bin/env python3
"""Writes THIRD_PARTY_LICENSES.txt: what Rain is made of, and under which terms.

bundle.sh runs this, so the file follows the dependencies. Texts that don't
come with a dependency are in assets/licenses.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TEXTS = ROOT / "assets/licenses"
FONTS = ROOT / "assets/fonts"
OUTPUT = ROOT / "THIRD_PARTY_LICENSES.txt"
TARGETS = ["aarch64-apple-darwin", "x86_64-apple-darwin"]
LINE = "=" * 78

# Parts that aren't Rust crates: name, what it is, link, text.
PARTS = [
    ("Ghostty", "libghostty-vt, the terminal engine, and the xterm-ghostty terminfo entry",
     "https://github.com/ghostty-org/ghostty", TEXTS / "ghostty.txt"),
    ("simdutf", "part of libghostty-vt",
     "https://github.com/simdutf/simdutf", TEXTS / "simdutf.txt"),
    ("Highway", "part of libghostty-vt",
     "https://github.com/google/highway", TEXTS / "highway.txt"),
    ("Wuffs", "part of libghostty-vt",
     "https://github.com/google/wuffs", TEXTS / "wuffs.txt"),
    ("uucode", "part of libghostty-vt",
     "https://github.com/jacobsandlund/uucode", TEXTS / "uucode.txt"),
    ("Zig", "runtime and standard library, part of libghostty-vt",
     "https://ziglang.org", TEXTS / "zig.txt"),
    ("iTerm2-Color-Schemes", "the built-in themes, except Rain's own",
     "https://github.com/mbadolato/iTerm2-Color-Schemes", TEXTS / "iterm2-color-schemes.txt"),
    ("zsh-capture-completion", "Rain's completion helper for zsh is based on it",
     "https://github.com/Valodim/zsh-capture-completion", TEXTS / "zsh-capture-completion.txt"),
    ("JetBrains Mono", "the default font",
     "https://github.com/JetBrains/JetBrainsMono", FONTS / "JetBrainsMono-LICENSE.txt"),
    ("Nerd Fonts", "the symbols font. Its icons come from several projects, listed in\n"
     "https://github.com/ryanoasis/nerd-fonts/blob/master/license-audit.md",
     "https://github.com/ryanoasis/nerd-fonts", FONTS / "SymbolsNerdFont-LICENSE.txt"),
]

# Crates that are published without the text of their license.
MISSING = {
    "accesskit": ["accesskit.txt", "chromium.txt"],
    "block2": ["objc2.txt"],
    "dispatch2": ["objc2.txt"],
    "libghostty-vt": ["libghostty-rs.txt"],
    "lyon": ["lyon.txt"],
    "objc": ["objc2.txt"],
    "pathfinder": ["pathfinder.txt"],
    "profiling": ["profiling.txt"],
    "seahash": ["seahash.txt"],
    "svg_fmt": ["svg_fmt.txt"],
    "taffy": ["taffy.txt"],
}

LICENSE_FILE = re.compile(r"(?i)(licen[sc]e|copying|copyright|notice|unlicense)")
# Always needed, whichever license is picked.
EXTRA_FILE = re.compile(r"(?i)(notice|third.?party)")


def cargo(*arguments):
    command = ["cargo", *arguments]
    result = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
    if result.returncode:
        sys.exit(f"{' '.join(command)} failed:\n{result.stderr}")
    return result.stdout


def crates():
    """Every crate that ends up in the app. Build tools don't."""
    found, used = {}, set()
    for target in TARGETS:
        metadata = cargo("metadata", "--locked", "--format-version", "1", "--filter-platform", target)
        for package in json.loads(metadata)["packages"]:
            found[package["name"], package["version"]] = package
        tree = cargo("tree", "--locked", "-p", "rain", "-e", "normal", "--target", target,
                     "--prefix", "none", "--format", "{p}")
        used.update(re.findall(r"^(\S+) v(\S+)", tree, re.MULTILINE))
    return [found[key] for key in sorted(used) if found[key]["source"]]


def texts(package):
    """The license texts of a crate. MIT is picked where there is a choice."""
    directory = Path(package["manifest_path"]).parent
    files = sorted(path for path in directory.iterdir()
                   if path.is_file() and LICENSE_FILE.match(path.name))
    terms = package["license"] or ""
    if "MIT" in terms and " AND " not in terms:
        mit = [path for path in files if "MIT" in path.name.upper()]
        if mit:
            files = mit + [path for path in files if EXTRA_FILE.search(path.name) and path not in mit]
    if not files:
        name = package["name"]
        known = [value for prefix, value in MISSING.items() if name.startswith(prefix)]
        if not known:
            sys.exit(f"{name} comes without a license text. Add it to assets/licenses and MISSING.")
        files = [TEXTS / file for file in known[0]]
    return [path.read_text(encoding="utf-8", errors="replace").strip() for path in files]


def main():
    out = [
        "Rain is made with the work of many others. This file lists it, with the license",
        "of each. Rain's own license is in LICENSE.",
        "",
        "Written by scripts/licenses.py. Don't edit it by hand.",
        "",
    ]
    for name, what, link, path in PARTS:
        text = path.read_text(encoding="utf-8").strip()
        out += [LINE, f"{name}: {what}", link, LINE, "", text, ""]

    # Many crates share the same text, which is then given once.
    groups = {}
    packages = crates()
    for package in packages:
        for text in texts(package):
            key = " ".join(text.split())
            groups.setdefault(key, (text, []))[1].append(package)
    for text, users in sorted(groups.values(), key=lambda group: (-len(group[1]), group[1][0]["name"])):
        out += [LINE, "Rust crates:" if len(users) > 1 else "Rust crate:"]
        for package in users:
            link = package["repository"] or f"https://crates.io/crates/{package['name']}"
            out.append(f"  {package['name']} {package['version']} ({package['license']}) {link}")
        out += [LINE, "", text, ""]

    content = "\n".join(line.rstrip() for line in "\n".join(out).splitlines()) + "\n"
    if not OUTPUT.exists() or OUTPUT.read_text(encoding="utf-8") != content:
        OUTPUT.write_text(content, encoding="utf-8")
        print(f"Updated {OUTPUT.name}: {len(PARTS)} parts and {len(packages)} crates")


main()
