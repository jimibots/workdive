#!/bin/sh
# Build a drag-to-install DMG for WorkDive on macOS.
#
#   scripts/build-dmg.sh                 # release build + dist/WorkDive-<ver>-<arch>.dmg
#   scripts/build-dmg.sh --skip-build    # reuse target/release/workdive
#   scripts/build-dmg.sh --sign "Developer ID Application: ..."   # hardened Developer ID
#
# Layout of the disk image: WorkDive.app, an Applications symlink for dragging,
# and the license/NOTICE files. The bundle is ad-hoc signed by default because
# WorkDive does not yet ship a notarized identity; clear the quarantine bit
# after copying (see the README shown in the DMG, or docs/macos.md).
set -eu

ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
cd "$ROOT"

SKIP_BUILD=0
SIGN_IDENTITY="-"
KEEP_STAGE=0
while [ $# -gt 0 ]; do
    case "$1" in
        --skip-build) SKIP_BUILD=1 ;;
        --sign) SIGN_IDENTITY=${2:?--sign needs an identity}; shift ;;
        --keep-stage) KEEP_STAGE=1 ;;
        -h|--help)
            awk 'NR>1 && /^#/ {sub(/^# ?/, ""); print; next} NR>1 && !/^#/ {exit}' "$0"
            exit 0
            ;;
        *) printf 'build-dmg: unknown option %s\n' "$1" >&2; exit 2 ;;
    esac
    shift
done

VERSION=$(awk '/^\[package\]/{p=1} p && /^version *=/{gsub(/"/,"",$3); print $3; exit}' Cargo.toml)
ARCH=$(uname -m)
APP_NAME="WorkDive"
BUNDLE="${APP_NAME}.app"
DMG_NAME="${APP_NAME}-${VERSION}-${ARCH}.dmg"
DIST="$ROOT/dist"

BIN="$ROOT/target/release/workdive"
if [ "$SKIP_BUILD" -eq 0 ]; then
    cargo build --release --locked
fi
[ -x "$BIN" ] || { printf 'build-dmg: missing %s (run without --skip-build)\n' "$BIN" >&2; exit 1; }

# Never ship a binary the host cannot run.
if ! lipo -archs "$BIN" | grep -q "$ARCH"; then
    printf 'build-dmg: %s does not contain the host arch %s\n' "$BIN" "$ARCH" >&2
    exit 1
fi

ICNS="$ROOT/assets/AppIcon.icns"
if [ ! -f "$ICNS" ]; then
    python3 "$ROOT/scripts/make-app-icon.py" --output "$ICNS"
fi

STAGE=$(mktemp -d "${TMPDIR:-/tmp}/workdive-dmg.XXXXXX")
cleanup() { [ "$KEEP_STAGE" -eq 1 ] || rm -rf "$STAGE"; }
trap cleanup EXIT

APP="$STAGE/$BUNDLE"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/bin" "$APP/Contents/Resources/licenses"

cp "$BIN" "$APP/Contents/Resources/bin/workdive"
chmod 755 "$APP/Contents/Resources/bin/workdive"
install -m 755 "$ROOT/scripts/macos/launcher.sh" "$APP/Contents/MacOS/$APP_NAME"
cp "$ICNS" "$APP/Contents/Resources/AppIcon.icns"
cp "$ROOT/scripts/macos/Info.plist" "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"
plutil -replace CFBundleShortVersionString -string "$VERSION" "$APP/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$VERSION" "$APP/Contents/Info.plist"

for f in LICENSE-MIT LICENSE-APACHE NOTICE; do
    cp "$ROOT/$f" "$APP/Contents/Resources/licenses/"
done
cp -R "$ROOT/THIRD_PARTY_LICENSES" "$APP/Contents/Resources/licenses/"

# Bundled local speech recognizers: whisper-server and the six dylibs it loads
# (+ its launcher that downloads the GGUF on first use) and the SenseVoice
# launcher (it bootstraps its Python venv and ModelScope model on first use).
# Neither model stays in the DMG (whisper medium ~514 MB, SenseVoice ~936 MB).
STT_OUT="$APP/Contents/Resources/tools/stt"
mkdir -p "$STT_OUT/bin"
cp "$ROOT/tools/stt/whisper.sh" "$STT_OUT/whisper.sh"
cp "$ROOT/tools/stt/sensevoice.sh" "$STT_OUT/sensevoice.sh"
chmod 755 "$STT_OUT/whisper.sh" "$STT_OUT/sensevoice.sh"
for f in whisper-server libwhisper.1.dylib libggml.1.dylib libggml-cpu.1.dylib \
         libggml-blas.1.dylib libggml-metal.1.dylib libggml-base.1.dylib; do
    src="$ROOT/tools/stt/bin/$f"
    [ -f "$src" ] || { printf 'build-dmg: missing %s (build whisper.cpp per tools/stt/README.md)\n' "$src" >&2; exit 1; }
    cp "$src" "$STT_OUT/bin/$f"
done
# The libraries sit next to the server; make it look there first so the bundle
# runs from any path (Applications, a mounted image, a test copy).
chmod 755 "$STT_OUT/bin/whisper-server"
install_name_tool -add_rpath @executable_path "$STT_OUT/bin/whisper-server" 2>/dev/null || true

# Sign inside-out: nested helpers, then the whisper dylibs/server, then the
# bundle that seals them all.
sign_one() {
    if [ "$SIGN_IDENTITY" = "-" ]; then
        codesign --force --sign - --timestamp=none "$1" >/dev/null
    else
        codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" "$1" >/dev/null
    fi
}
sign_one "$APP/Contents/Resources/bin/workdive"
for f in libggml-base.1.dylib libggml-blas.1.dylib libggml-cpu.1.dylib \
         libggml-metal.1.dylib libggml.1.dylib libwhisper.1.dylib; do
    sign_one "$STT_OUT/bin/$f"
done
sign_one "$STT_OUT/bin/whisper-server"
sign_one "$APP"
codesign --verify --deep --strict "$APP"

# Disk image staging: the app, a drag target, and the license files.
DMGROOT="$STAGE/dmgroot"
mkdir -p "$DMGROOT"
cp -R "$APP" "$DMGROOT/"
ln -s /Applications "$DMGROOT/Applications"
cp "$ROOT/README.md" "$DMGROOT/README.md"
cp "$ROOT/LICENSE-MIT" "$DMGROOT/LICENSE-MIT"
cp "$ROOT/LICENSE-APACHE" "$DMGROOT/LICENSE-APACHE"
cp "$ROOT/NOTICE" "$DMGROOT/NOTICE"

mkdir -p "$DIST"
TMP_DMG="$STAGE/$DMG_NAME"
hdiutil create -quiet -volname "$APP_NAME $VERSION" -srcfolder "$DMGROOT" \
    -fs HFS+ -format UDZO -imagekey zlib-level=9 -ov "$TMP_DMG"
hdiutil verify -quiet "$TMP_DMG"
cp "$TMP_DMG" "$DIST/$DMG_NAME"
SHA=$(shasum -a 256 "$DIST/$DMG_NAME" | awk '{print $1}')
printf '%s  %s\n' "$SHA" "$DMG_NAME" > "$DIST/$DMG_NAME.sha256"

# A short read-me for anyone who only has the disk image.
cat > "$DIST/INSTALL.txt" <<EOF
WorkDive ${VERSION} (${ARCH}) - macOS

1. Drag WorkDive.app onto Applications.
2. First launch: the app is ad-hoc signed (not notarized). If macOS blocks it,
   open System Settings > Privacy & Security and click Open Anyway, or run:
     xattr -dr com.apple.quarantine /Applications/WorkDive.app
3. Grant Screen Recording, Accessibility, Input Monitoring and Microphone
   when asked (System Settings > Privacy & Security). Input Monitoring is
   needed for the physical-takeover guard; without it the session starts paused.
4. Voice input: the setup wizard lets you pick Whisper or SenseVoice.
   SenseVoice downloads its 228 MB ONNX model automatically in the background
   the first time it is used (~/.config/workdive/models/sense-voice/, no
   Python). Whisper's 539 MB ggml-medium-q5_0.bin is manual: click Download in
   Settings > Speech. Both reuse their download offline afterwards.
5. WorkDive shows up as a menu-bar icon and a HUD pill. The CLI still works
   through the bundle:
     /Applications/WorkDive.app/Contents/MacOS/WorkDive --help
EOF

printf 'built %s  %s\n' "$DIST/$DMG_NAME" "$(du -h "$DIST/$DMG_NAME" | cut -f1)"
