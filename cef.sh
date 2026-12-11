#!/usr/bin/env bash
# Puts the CEF runtime brwsr builds against and ships in .cef (CEF_PATH in
# .cargo/config.toml): CEF's minimal distribution built from source with the
# proprietary codecs (H.264, AAC, HEVC), from cllpse/brwsr-cef's releases.
# The official builds leave those codecs out, so Google Photos, Twitch and
# most MP4 video on the web don't play in them. run.sh and package.sh call
# this first; it does nothing while .cef holds this archive. A plain
# `cargo build` in a tree without .cef downloads the official CEF instead.
#
# A new CEF version: run brwsr-cef's Build CEF workflow for it, then set the
# version and the SHA-256 of its release's .tar.bz2 below.
set -euo pipefail
cd "$(dirname "$0")"
version=158.0.6+g23f1736+chromium-158.0.8127.89
sha256=8483b850eaff60fd81f89e14c5bcde764187652ae1e83c9374ec1fee0a9897f0

# The official archive has the same name, so the hash tells them apart.
grep -qs "\"sha256\": \"$sha256\"" .cef/archive.json && exit 0

name=cef_binary_${version}_linux64_minimal
url=https://github.com/cllpse/brwsr-cef/releases/download/${version//+/%2B}/$name.tar.bz2
new=.cef.new
rm -rf "$new" .cef.old
mkdir -p "$new"
echo "Downloading CEF $version with the proprietary codecs"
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
