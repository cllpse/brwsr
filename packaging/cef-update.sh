#!/usr/bin/env bash
# Moves brwsr to the newest CEF that cllpse/brwsr-cef has published (its
# "embedded" variant, which its Watch CEF for brwsr workflow builds every night
# there is a new stable CEF, of any major version), and releases it: the
# CEF update workflow (.github/workflows/cef-update.yml) runs this.
#
# When that release is newer than cef.sh's, and the cef crate for its CEF is
# on crates.io:
#   1. cef.sh gets the release's version and SHA-256, Cargo.toml the crate's
#      major version, and Cargo.lock the crate; brwsr builds, and its tests and
#      clippy pass. That's the commit "Update CEF to <version>".
#   2. The next patch version of brwsr, as AGENTS.md's Releasing has it: the
#      changelog (an Unreleased section becomes the version, with the CEF line
#      first), Cargo.toml, the README, the package (package.sh), and the AUR
#      recipe. That's the commit "Release <version>".
#   3. Both are pushed to main, and the package released, with notes as
#      earlier releases' (their Known limits carried over). A release that
#      builds and passes its tests and clippy is taken to be sound: nothing
#      waits for a person.
# Anything that fails stops it, so the run fails and GitHub says so.
#
# Settings come from the environment:
#   DRY_RUN=1    build, test and package, but commit, push and release nothing
#   CHECK_ONLY=1 only say whether there's a newer CEF and its crate
#   FORCE=1      with DRY_RUN: go on with the newest release even when cef.sh
#                has it already, to try the build, tests and package
#   CRATE_WAIT_DAYS how long a release may wait for its crate before that's an
#                error (7)
# It needs gh (signed in, or GH_TOKEN), curl, jq, git, cargo and zstd.
set -euo pipefail
cd "$(dirname "$0")/.."

CEF_REPO=cllpse/brwsr-cef
CRATE_WAIT_DAYS=${CRATE_WAIT_DAYS:-7}
summary() {
  echo "$*"
  if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then echo "$*" >>"$GITHUB_STEP_SUMMARY"; fi
}
output() {
  if [[ -n "${GITHUB_OUTPUT:-}" ]]; then echo "$1" >>"$GITHUB_OUTPUT"; fi
}
fail() {
  echo "::error::$*" >&2
  exit 1
}

# --- What there is ---------------------------------------------------------

current=$(sed -n 's/^version=\(.*\)$/\1/p' cef.sh)
[[ -n $current ]] || fail "No version= in cef.sh."
tag=$(gh release list -R "$CEF_REPO" --limit 100 --exclude-drafts --exclude-pre-releases \
  --json tagName --jq '.[].tagName | select(endswith("-embedded"))' |
  sed 's/-embedded$//' | sort -V | tail -1)
[[ -n $tag ]] || fail "No embedded release in $CEF_REPO."
version=$tag
tag=$version-embedded
if [[ -n "${FORCE:-}" && -z "${DRY_RUN:-}" ]]; then fail "FORCE is only for dry runs."; fi
if [[ -z "${FORCE:-}" ]] && [[ $version == "$current" || "$(printf '%s\n%s\n' "$current" "$version" | sort -V | tail -1)" != "$version" ]]; then
  summary "brwsr is on CEF $current; $CEF_REPO's newest embedded release is $version. Nothing to do."
  output "new=false"
  exit 0
fi
short=${version%%+*}
major=${short%%.*}
chromium=${version##*+chromium-}

# The cef crate's versions carry CEF's in their build metadata (158.1.0+158.0.7).
crate=$(curl -fsSL --retry 3 https://index.crates.io/3/c/cef |
  jq -r --arg short "$short" 'select(.yanked | not) | .vers | select(endswith("+" + $short))' |
  sort -V | tail -1)
if [[ -z $crate ]]; then
  published=$(gh release view "$tag" -R "$CEF_REPO" --json publishedAt --jq .publishedAt)
  age=$((($(date +%s) - $(date -d "$published" +%s)) / 86400))
  if ((age >= CRATE_WAIT_DAYS)); then
    fail "CEF $version was released $age days ago, and crates.io still has no cef crate for CEF $short."
  fi
  summary "CEF $version is out, but the cef crate for CEF $short isn't on crates.io yet; trying again on the next run."
  output "new=false"
  exit 0
fi
summary "Moving from CEF $current to $version, with the cef crate $crate."
output "new=true"
[[ -z "${CHECK_ONLY:-}" ]] || exit 0

sha256=$(gh release download "$tag" -R "$CEF_REPO" --pattern '*_linux64_minimal.tar.bz2.sha256' --output - | cut -d' ' -f1)
[[ $sha256 =~ ^[0-9a-f]{64}$ ]] || fail "No SHA-256 for the linux64 archive of $tag."

# --- 1. CEF -------------------------------------------------------------------

old_major=$(sed -n 's/^cef = "\([0-9]*\)"$/\1/p' Cargo.toml)
[[ -n $old_major ]] || fail "No cef = \"<major>\" in Cargo.toml."
sed -i "s/^version=.*/version=$version/; s/^sha256=.*/sha256=$sha256/" cef.sh
sed -i "s/^cef = \"$old_major\"$/cef = \"$major\"/" Cargo.toml
cargo update -p cef --precise "$crate"
if [[ $major != "$old_major" ]]; then
  # The README names the Chromium brwsr renders with.
  sed -i "s/Chromium $old_major through/Chromium $major through/; s/as Chrome $old_major, so/as Chrome $major, so/; s/web platform of Chrome $old_major,/web platform of Chrome $major,/" README.md
fi

# A release build, the tests and clippy, on the tree as it is.
check() {
  ./cef.sh
  cargo build --release # also moves Cargo.lock to a new version
  # The bundle the tests find libcef.so in, as run.sh leaves it.
  cef_dir=$(dirname "$(find -L .cef -name libcef.so | head -1)")
  mkdir -p target/bundle-release
  for f in "$cef_dir"/*; do
    case "$(basename "$f")" in include | cmake | libcef_dll | tests | CMakeLists.txt | *.txt | *.md | *.html | archive.json) continue ;; esac
    ln -sfn "$(realpath "$f")" "target/bundle-release/$(basename "$f")"
  done
  cp target/release/brwsr target/bundle-release/brwsr
  LD_LIBRARY_PATH=target/bundle-release cargo test --release --locked
  cargo clippy --release --all-targets --locked -- -D warnings
}
start=$(git rev-parse HEAD)
check

git add cef.sh Cargo.toml Cargo.lock README.md
if [[ -z "${DRY_RUN:-}" ]]; then
  git commit -q -m "Update CEF to $short" -m "CEF $version, from $CEF_REPO's release $tag, with the cef crate $crate. Built, tested and checked with clippy by the CEF update workflow."
fi

# --- 2. The release ----------------------------------------------------------

old=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
IFS=. read -r a b c <<<"$old"
new=$a.$b.$((c + 1))
date=$(LC_ALL=C date -u +"%-d %B %Y")
line="- Chromium $chromium, through CEF $short."
if [[ $major != "$old_major" ]]; then
  line="- Chromium $major (Chromium $chromium, through CEF $short): the web platform of Chrome $major."
fi
if grep -q '^## Unreleased$' CHANGELOG.md; then
  # The CEF line leads the Unreleased section's list.
  awk -v head="## $new ($date)" -v line="$line" '
    !done && /^## Unreleased$/ { print head; getline; print; print line; done = 1; next } { print }
  ' CHANGELOG.md >CHANGELOG.md.new
else
  awk -v head="## $new ($date)" -v line="$line" '
    !done && /^## [0-9]/ { print head; print ""; print line; print ""; done = 1 } { print }
  ' CHANGELOG.md >CHANGELOG.md.new
fi
mv CHANGELOG.md.new CHANGELOG.md
sed -i "0,/^version = \"$old\"/s//version = \"$new\"/" Cargo.toml
sed -i "s/brwsr-$old-x86_64/brwsr-$new-x86_64/g" README.md
archive=dist/brwsr-$new-x86_64.tar.zst

# The package, and the AUR recipe for it, with what makepkg --printsrcinfo
# would make of it.
package() {
  cargo build --release # also moves Cargo.lock to the new version
  ./package.sh
  (cd dist && sha256sum -c --quiet "brwsr-$new-x86_64.tar.zst.sha256")
  package_sha=$(cut -d' ' -f1 "$archive.sha256")
  sed -i "s/^pkgver=.*/pkgver=$new/; s/^pkgrel=.*/pkgrel=1/; s/^sha256sums=.*/sha256sums=('$package_sha')/" packaging/aur/PKGBUILD
  sed -i "s/^\tpkgver = .*/\tpkgver = $new/; s/^\tpkgrel = .*/\tpkgrel = 1/; s/^\tsha256sums = .*/\tsha256sums = $package_sha/; s#/download/v$old/brwsr-$old-x86_64#/download/v$new/brwsr-$new-x86_64#" packaging/aur/.SRCINFO
  grep -q "pkgver = $new" packaging/aur/.SRCINFO && grep -q "v$new/brwsr-$new" packaging/aur/.SRCINFO ||
    fail "packaging/aur/.SRCINFO didn't take version $new."
}
package

# The notes: the changelog's list, then as earlier releases'.
notes=$(mktemp)
anchor=$(echo "$new ($date)" | tr '[:upper:]' '[:lower:]' | tr -d '.()' | tr ' ' '-')
write_notes() {
{
  echo "## What's new"
  echo
  awk -v head="## $new ($date)" '$0 == head { on = 1; next } on && /^## / { exit } on && /^- / { print }' CHANGELOG.md
  echo
  echo "## Install or update"
  echo
  echo "It needs Omarchy on an x86-64 machine. Close brwsr first if it's running, then:"
  echo
  echo '```sh'
  echo "tar -xf brwsr-$new-x86_64.tar.zst"
  echo "brwsr-$new-x86_64/install.sh"
  echo '```'
  echo
  echo "It installs for your user, without root, and replaces an earlier install. \`install.sh --uninstall\` removes it. Your profile stays in \`~/.local/share/brwsr\` either way."
  echo
  gh release view -R "${GITHUB_REPOSITORY:-cllpse/brwsr}" --json body --jq .body | tr -d '\r' |
    awk '/^## Known limits/ { on = 1 } on && /^Every release in short/ { exit } on { print }'
  echo "Every release in short: [CHANGELOG.md](https://github.com/cllpse/brwsr/blob/main/CHANGELOG.md#$anchor)."
} >"$notes"
}
write_notes
echo "--- Release notes ---"
cat "$notes"

if [[ -n "${DRY_RUN:-}" ]]; then
  summary "Dry run: built, tested and packaged brwsr $new on CEF $version; nothing committed, pushed or released."
  exit 0
fi
git add CHANGELOG.md Cargo.toml Cargo.lock README.md packaging/aur
git commit -q -m "Release $new"

# Pushes to main while this ran (the build takes about 20 minutes) would
# make the push fail. The two commits then go on top of the new main, which
# is built, tested and packaged again, so the release is what its tag holds.
# Commits that clash with them (a version or changelog change of their own)
# stop it, and the run fails.
for attempt in 1 2 3 4; do
  git fetch -q origin main
  if [[ "$(git rev-parse origin/main)" == "$start" ]] && git push origin HEAD:main; then
    break
  fi
  ((attempt < 4)) || fail "main kept moving; brwsr $new wasn't pushed or released."
  summary "main moved while this ran; putting the CEF update and brwsr $new on top of it."
  git rebase origin/main || { git rebase --abort; fail "The CEF update and brwsr $new don't apply on top of main as it is now."; }
  start=$(git rev-parse origin/main)
  check
  package
  write_notes
  git add Cargo.lock packaging/aur
  git diff --cached --quiet || git commit -q --amend --no-edit
done
gh release create "v$new" "$archive" "$archive.sha256" --target "$(git rev-parse HEAD)" \
  --title "brwsr $new" --notes-file "$notes"
summary "Released brwsr $new on CEF $version."
output "release=$new"
