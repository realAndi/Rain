#!/usr/bin/env bash
# Publish a version on GitHub. Every Rain then updates itself to it.
#
#   ./scripts/release.sh v0.2.0
#
# The tag has to be on GitHub already. This builds a fresh copy of it, so
# unfinished work in this folder can't get in. It signs with the Developer ID
# in your keychain, which is why it runs on a Mac of yours and not on GitHub:
# nobody can send out an update by getting into the GitHub account alone.
set -euo pipefail
cd "$(dirname "$0")/.."

repository=realAndi/Rain
tag="${1:-}"
version="${tag#v}"
say() { printf '\n%s\n' "$*"; }
stop() { echo "$*" >&2; exit 1; }

[[ "$tag" == v* ]] || stop "Say which version, such as: ./scripts/release.sh v0.2.0"
commit="$(git rev-parse --verify --quiet "$tag^{commit}")" || stop "There is no tag $tag here."
[[ "$(gh api "repos/$repository/commits/$tag" --jq .sha 2>/dev/null)" == "$commit" ]] ||
  stop "GitHub doesn't have this $tag. Push it first: git push origin main $tag"
if gh release view "$tag" --repo "$repository" >/dev/null 2>&1; then
  stop "$tag is published already."
fi

# Always in the same place, so that dependencies are only compiled once.
place="$PWD/target/releasing"
copy="$place/rain"
rm -rf "$copy"
mkdir -p "$place/target"
git clone --quiet --branch "$tag" "$PWD" "$copy" 2>/dev/null
[[ "$(git -C "$copy" rev-parse HEAD)" == "$commit" ]] || stop "The copy isn't $tag."
ln -s "$place/target" "$copy/target"
cd "$copy"
grep -qx "version = \"$version\"" Cargo.toml || stop "Cargo.toml in $tag has another version."

say "Testing Rain $version"
./scripts/setup.sh
cargo test --workspace --locked

say "Building Rain $version"
./scripts/bundle.sh --release
zip="$copy/dist/Rain-$version.zip"
hash="$(shasum -a 256 "$zip" | cut -d' ' -f1)"

say "Publishing Rain $version"
{
  git log -1 --format=%b "$commit"
  echo
  echo "Rain updates itself, except for version 0.1.0, which can't yet. To install it, download \`Rain-$version.zip\`, unzip it, and move Rain to your Applications folder. It needs a Mac with Apple silicon. It isn't notarised by Apple yet, so macOS stops it the first time: open System Settings, go to Privacy & Security, and choose Open Anyway."
  echo
  echo "SHA-256 of the zip: \`$hash\`"
} > "$place/notes.md"
# Becomes public only once the zip is up, so no Rain finds half of it.
gh release create "$tag" "$zip" --repo "$repository" --verify-tag \
  --title "Rain $version" --notes-file "$place/notes.md"

# What people get has to be what was built here.
url="https://github.com/$repository/releases/download/$tag/Rain-$version.zip"
published="$(curl -fsSL --retry 5 --retry-all-errors "$url" | shasum -a 256 | cut -d' ' -f1)"
[[ "$published" == "$hash" ]] || stop "The published zip differs from the one built here. Check $url"
say "Rain $version is out: https://github.com/$repository/releases/tag/$tag"
