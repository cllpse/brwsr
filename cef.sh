#!/usr/bin/env bash
# Puts the CEF runtime brwsr builds against and ships in .cef (CEF_PATH in
# .cargo/config.toml): CEF's minimal distribution built from source with the
# proprietary codecs (H.264, AAC, HEVC) and the Wayland embedding pages are
# drawn through (src/embed.rs), from cllpse/brwsr-cef's releases of its
# "embedded" variant (branch wayland-embed). The official builds leave those
# codecs out, so Google Photos, Twitch and most MP4 video on the web don't
# play in them, and can't embed a page. run.sh and package.sh call
# this first; it does nothing while .cef holds this archive. A plain
# `cargo build` in a tree without .cef downloads the official CEF instead.
#
# A new CEF version: run brwsr-cef's Build CEF workflow for it on its
# wayland-embed branch, then set the version and the SHA-256 of its
# release's .tar.bz2 below (see AGENTS.md).
set -euo pipefail
cd "$(dirname "$0")"
version=158.0.7+g8900448+chromium-158.0.8127.108
# The variant's release has a tag of its own, and an archive of the same
# name as the plain codec build's.
tag=$version-embedded
sha256=1529220e1f928dbd1cdf38c88147bfca7d5b90b75330bfadea9423caec64120b

# The official archive has the same name, so the hash tells them apart.
grep -qs "\"sha256\": \"$sha256\"" .cef/archive.json && exit 0

name=cef_binary_${version}_linux64_minimal
url=https://github.com/cllpse/brwsr-cef/releases/download/${tag//+/%2B}/$name.tar.bz2
new=.cef.new
rm -rf "$new" .cef.old
mkdir -p "$new"
echo "Downloading CEF $tag with the proprietary codecs and Wayland embedding"
curl -fL --retry 3 --progress-bar -o "$new/$name.tar.bz2" "$url"
echo "$sha256  $new/$name.tar.bz2" | sha256sum -c --quiet
# Fresh modification times, so cargo sees .cef change and rebuilds CEF's
# wrapper library against it.
tar -C "$new" -xjmf "$new/$name.tar.bz2"

# The layout the cef crate's own download leaves: the runtime and its
# resources side by side, with what the wrapper library builds from.
dist=$new/$name
mkdir "$new/cef"
mv "$dist"/Release/* "$dist"/Resources/* "$new/cef/"
mv "$dist"/{CMakeLists.txt,cmake,include,libcef_dll,CREDITS.html} "$new/cef/"
sha1=$(sha1sum "$new/$name.tar.bz2" | cut -d' ' -f1)
printf '{\n  "type": "minimal",\n  "name": "%s",\n  "sha1": "%s",\n  "sha256": "%s"\n}\n' \
  "$name.tar.bz2" "$sha1" "$sha256" >"$new/cef/archive.json"

[ -e .cef ] && mv .cef .cef.old
mv "$new/cef" .cef
rm -rf "$new" .cef.old
