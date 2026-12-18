#!/bin/bash
# Builds CornerDesk's macOS app and DMG: the same Tauri shell Windows and Linux run, with CornerDesk's helper under its
# Resources (search-service, index-service, download-model — one Swift binary, llama.cpp linked in statically). Needs
# Swift, Rust, and Tauri's CLI through npx (Node). Run scripts/build-llama.sh first (it does nothing when the build is
# already there):
#   scripts/package-macos.sh      → shell/src-tauri/target/release/bundle/dmg/
# With TAURI_SIGNING_PRIVATE_KEY (and its password) the packages are signed for in-app updates, as the Windows and
# Linux ones are. Signed with a Developer ID (and notarized) when the Apple signing environment is set, ad-hoc else.
set -euo pipefail
cd "$(dirname "$0")/.."
TAURI_CLI=2.12.2
[[ -f Vendor/llama/lib/libllamacpp.a ]] || { echo "no Vendor/llama: run scripts/build-llama.sh first" >&2; exit 1; }
swift build -c release --product cornerdesk
BIN="$(swift build -c release --show-bin-path)"
# The helper the shell runs goes in as the app's resources: in the bundle it lands under Contents/Resources/helper,
# where default_helper() looks ("cornerdesk" and the app's own "CornerDesk" can't share Contents/MacOS).
helper=shell/src-tauri/helper
rm -rf "$helper"
mkdir -p "$helper"
cp "$BIN/cornerdesk" "$helper/"
# Packages of an earlier build (another version) would be taken for this one's.
rm -rf shell/src-tauri/target/release/bundle/dmg shell/src-tauri/target/release/bundle/macos
# With the release's signing key the packages that update themselves are signed for in-app updates (a .sig beside each),
# as the Windows and Linux ones are.
signing=
if [[ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]]; then
  if grep -q '"pubkey": ""' shell/src-tauri/tauri.conf.json; then
    echo "the signing key is set, but plugins.updater.pubkey in shell/src-tauri/tauri.conf.json is empty" >&2
    exit 1
  fi
  signing=',"createUpdaterArtifacts":true'
fi
resources='{"helper/":"helper/"}'
(cd shell/src-tauri && npx --yes "@tauri-apps/cli@$TAURI_CLI" build --bundles app \
  --config "{\"bundle\":{\"resources\":$resources$signing}}")
# The bundle's signature: Tauri's bundler leaves the app without one unless an identity is set, and a bundle only
# linker-signed is what Gatekeeper calls damaged ("app is damaged and can't be opened"). Check the signature the
# bundler made; when it doesn't hold (no Developer ID in the environment), sign the helper and the app ad-hoc so the
# bundle carries a valid one — a Developer ID signature passes the check and is kept as it is.
APP=shell/src-tauri/target/release/bundle/macos/CornerDesk.app
if ! codesign --verify --deep --strict "$APP" 2>/dev/null; then
  codesign --force --sign - "$APP/Contents/Resources/helper/cornerdesk"
  codesign --force --sign - "$APP"
  codesign --verify --deep --strict "$APP"
fi
# The DMG the same way scripts/release.sh makes the Mac app's: the app beside a link to /Applications. (Tauri's own
# DMG step runs AppleScript in the Finder, which fails wherever there's no window server.)
VERSION=$(python3 -c "import json; print(json.load(open('shell/src-tauri/tauri.conf.json'))['version'])")
stage=$(mktemp -d)
ditto shell/src-tauri/target/release/bundle/macos/CornerDesk.app "$stage/CornerDesk.app"
ln -s /Applications "$stage/Applications"
DMG="shell/src-tauri/target/release/bundle/dmg/CornerDesk-$VERSION.dmg"
mkdir -p "$(dirname "$DMG")"
hdiutil create -quiet -volname "CornerDesk" -srcfolder "$stage" -fs HFS+ -format ULFO -ov "$DMG"
rm -rf "$stage"
ls -la "$(dirname "$DMG")"
