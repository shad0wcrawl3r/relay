#!/usr/bin/env bash
# Builds the native app into a macOS bundle with everything it runs:
#
#   Relay.app/Contents/MacOS/
#     relay-native      the app (GPUI)
#     relay-core        Go services (built with -tags core,production)
#     relay-term-host   owns the terminal's shells
#     relay-devto       built-in plugins, started from beside the app
#     relay-buffer
#     relay-plane
#
# and a zip of it with its sha256. The version is build/config.yml's, as
# for the Wails app; the Info.plist is written here from it, so releasing
# has no extra file to bump.
#
# Usage: native/scripts/package-macos.sh [--target aarch64-apple-darwin|x86_64-apple-darwin]
# Output: bin/native/ (OUT overrides it).
#
# The bundle is signed ad hoc, which is enough to run it on this Mac.
# Developer ID signing and notarisation need Apple credentials and belong in
# CI; nothing here uses or asks for them.
set -euo pipefail

root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"

target=""
if [[ "${1:-}" == "--target" ]]; then
  target="${2:?--target needs a triple}"
fi
case "$target" in
  "") arch=$(uname -m); [[ "$arch" == "x86_64" ]] && goarch=amd64 || goarch=arm64 ;;
  aarch64-apple-darwin) goarch=arm64 ;;
  x86_64-apple-darwin) goarch=amd64 ;;
  *) echo "unsupported target $target" >&2; exit 2 ;;
esac
platform="darwin-$goarch"

# Every binary targets the same macOS as the Info.plist says: 13, the
# oldest this Go version builds its runtime for.
export MACOSX_DEPLOYMENT_TARGET=13.0

version=$(sed -n 's/^  version: "\([^"]*\)".*/\1/p' build/config.yml | head -1)
[[ -n "$version" ]] || { echo "no version in build/config.yml" >&2; exit 1; }
commit=$(git rev-parse --short=10 HEAD 2>/dev/null || true)
commit_date=$(git log -1 --format=%cI 2>/dev/null || true)
if [[ -n "$(git status --porcelain 2>/dev/null)" ]]; then
  echo "warning: uncommitted changes; the build is stamped with $commit anyway" >&2
fi

out=${OUT:-$root/bin/native}
app="$out/Relay.app"
echo "Relay $version ($commit) for $platform → $app"

# Rust: the app, the terminal host and the built-in plugins.
cargo_target=()
rust_out="$root/native/target/release"
if [[ -n "$target" ]]; then
  cargo_target=(--target "$target")
  rust_out="$root/native/target/$target/release"
fi
bins=(relay-native relay-term-host relay-devto relay-buffer relay-plane)
pkgs=()
for b in "${bins[@]}"; do pkgs+=(-p "$b"); done
(cd native && cargo build --release --locked ${cargo_target[@]+"${cargo_target[@]}"} "${pkgs[@]}")

# Go: relay-core, as a release build (What's new, the update check).
core_tmp=$(mktemp -d)
trap 'rm -rf "$core_tmp"' EXIT
CGO_ENABLED=1 GOOS=darwin GOARCH=$goarch CGO_CFLAGS="-mmacosx-version-min=13.0" CGO_LDFLAGS="-mmacosx-version-min=13.0" \
  go build -tags core,production -trimpath -buildvcs=false \
  -ldflags "-w -s -X main.buildCommit=$commit -X main.buildCommitDate=$commit_date" \
  -o "$core_tmp/relay-core" .

# The bundle, from scratch.
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
for b in "${bins[@]}"; do
  cp "$rust_out/$b" "$app/Contents/MacOS/$b"
done
cp "$core_tmp/relay-core" "$app/Contents/MacOS/relay-core"
cp build/darwin/icons.icns "$app/Contents/Resources/icons.icns"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
	<dict>
		<key>CFBundleExecutable</key>
		<string>relay-native</string>
		<key>CFBundleIconFile</key>
		<string>icons</string>
		<key>CFBundleIdentifier</key>
		<string>dev.shadowcrawler.relay.native</string>
		<key>CFBundleName</key>
		<string>Relay</string>
		<key>CFBundleDisplayName</key>
		<string>Relay</string>
		<key>CFBundlePackageType</key>
		<string>APPL</string>
		<key>CFBundleShortVersionString</key>
		<string>$version</string>
		<key>CFBundleVersion</key>
		<string>$version</string>
		<key>LSMinimumSystemVersion</key>
		<string>13.0.0</string>
		<key>NSHighResolutionCapable</key>
		<true/>
		<!-- For the Calendar plugin, installed from Relay's index: macOS asks on the app's behalf. -->
		<key>NSCalendarsFullAccessUsageDescription</key>
		<string>Relay shows your calendars' events on its Timeline, and adds or changes events there when you ask.</string>
		<key>NSCalendarsUsageDescription</key>
		<string>Relay shows your calendars' events on its Timeline, and adds or changes events there when you ask.</string>
		<key>NSHumanReadableCopyright</key>
		<string>© 2026, Ashwin Belbase</string>
	</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist" >/dev/null

# Every executable the app starts must be there and runnable.
for b in "${bins[@]}" relay-core; do
  [[ -x "$app/Contents/MacOS/$b" ]] || { echo "missing $b" >&2; exit 1; }
done

codesign --force --deep --sign - "$app"
codesign --verify --deep --strict "$app"

zip="$out/Relay-native-$version-$platform.zip"
rm -f "$zip"
ditto -c -k --keepParent "$app" "$zip"
(cd "$out" && shasum -a 256 "$(basename "$zip")" > "$(basename "$zip").sha256")
echo "built $app"
echo "      $zip"
cat "$zip.sha256"
