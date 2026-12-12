#!/usr/bin/env bash
# Publishes the pacman repository `brwsr`: the package brwsr-bin, built from
# packaging/aur/PKGBUILD, and the repository's database, as files of the
# GitHub release tagged `repo`, which pacman reads from
#
#   [brwsr]
#   SigLevel = Optional TrustAll
#   Server = https://github.com/cllpse/brwsr/releases/download/repo
#
# Run it after a release is published, with the PKGBUILD updated to it
# (AGENTS.md, Releasing). Unsigned: pacman trusts what that address serves.
set -euo pipefail
cd "$(dirname "$0")/.."
repo=cllpse/brwsr
tag=repo
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# The release archive is in dist/ after package.sh; makepkg checks it
# against the PKGBUILD's sha256 either way, and downloads it if missing.
cp packaging/aur/PKGBUILD "$work/"
version=$(sed -n 's/^pkgver=//p' packaging/aur/PKGBUILD)
archive=dist/brwsr-$version-x86_64.tar.zst
[ -f "$archive" ] && cp "$archive" "$work/"
(cd "$work" && makepkg -f --noconfirm >/dev/null)
package=$(cd "$work" && ls brwsr-bin-*.pkg.tar.zst)

# The database lists only this package, so it's made anew each time.
# GitHub's release files can't be links: brwsr.db and brwsr.files are
# copies of the archives repo-add makes.
(cd "$work" && repo-add -q brwsr.db.tar.gz "$package")
rm "$work/brwsr.db" "$work/brwsr.files"
cp "$work/brwsr.db.tar.gz" "$work/brwsr.db"
cp "$work/brwsr.files.tar.gz" "$work/brwsr.files"

if ! gh release view "$tag" -R "$repo" >/dev/null 2>&1; then
  gh release create "$tag" -R "$repo" --title "pacman repository" --prerelease --latest=false \
    --notes "brwsr's pacman repository: the package brwsr-bin and its database, which pacman reads. Add to /etc/pacman.conf:

\`\`\`
[brwsr]
SigLevel = Optional TrustAll
Server = https://github.com/$repo/releases/download/$tag
\`\`\`

Then \`sudo pacman -Syu brwsr-bin\`; updates come with the rest of the system."
fi
gh release upload "$tag" -R "$repo" --clobber \
  "$work/$package" "$work/brwsr.db" "$work/brwsr.files" "$work/brwsr.db.tar.gz" "$work/brwsr.files.tar.gz"
# Older packages go once the database no longer lists them.
gh release view "$tag" -R "$repo" --json assets --jq '.assets[].name' |
  grep '^brwsr-bin-.*\.pkg\.tar\.zst$' | grep -vxF "$package" |
  while read -r old; do gh release delete-asset "$tag" "$old" -R "$repo" -y; done
echo "Published $package to the repository $tag."
