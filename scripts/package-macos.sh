#!/usr/bin/env bash
# Internal test bundle only. No signing identity, upload or publishing.
set -euo pipefail
app="target/release/bundle/macos/Velocal Ride.app"
if LC_ALL=C grep -aFq -- "$HOME/" "$app/Contents/MacOS/velocal-trainer-app"; then
  echo "Local home directory found in binary. Rebuild with make candidate." >&2
  exit 1
fi
version=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist")
expected=$(node -p "require('./app/src-tauri/tauri.conf.json').version")
[[ "$version" = "$expected" ]] || { echo "Bundle/version mismatch" >&2; exit 1; }
revision=$(git rev-parse HEAD)
if [[ "$revision" != "${VELOCAL_REVISION:?Use make candidate}" || -n $(git status --porcelain) ]]; then
  echo "The source changed during packaging. Rebuild from a clean revision." >&2
  exit 1
fi
for file in LICENSE THIRD_PARTY_NOTICES.md PRIVACY.md CHANGELOG.md; do
  cmp "$file" "$app/Contents/Resources/$file"
done
id="Velocal-Ride-$version-${revision:0:12}"
name="$id-macos-$(uname -m)-test.zip"
source="$id-source.tar.gz"
out="target/candidate/$id"
mkdir -p "$out"
cp target/velocal.cdx.json "$out/$id.cdx.json"
git archive --format=tar.gz --prefix="$id/" --output="$out/$source" "$revision"
ditto -c -k --sequesterRsrc --keepParent "$app" "$out/$name"
printf 'Velocal Ride %s · private test build\nGit revision %s\nArchitecture %s\nNo Developer ID signing or notarization. See README.md in the source archive.\n' \
  "$version" "$revision" "$(uname -m)" > "$out/BUILD.txt"
cd "$out"
shasum -a 256 "$name" "$source" "$id.cdx.json" BUILD.txt > SHA256SUMS
shasum -a 256 -c SHA256SUMS
