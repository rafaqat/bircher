#!/bin/sh
# Builds Bircher.app from the sidecar, the UI and the core. With --install it also copies the app to /Applications.
#
# With --dev it builds "Bircher Dev.app": the same program with its own bundle identifier, data folder, Keychain
# item and permissions of macOS (src-tauri/src/identity.rs). Use it to try a new build. It cannot open the
# meetings of Bircher.app, and --install does not replace Bircher.app.
#
# macOS ties the microphone permission, the system-audio permission and the Keychain item to the signature.
# A certificate keeps them across rebuilds. An ad-hoc signature ("-") asks again after every rebuild.
# BIRCHER_SIGN_IDENTITY names the identity. Without it: the first Developer ID Application certificate, then
# the first Apple Development certificate, then ad hoc.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)

name=Bircher
bundle_id=app.bircher.notes
install=0
for argument in "$@"; do
    case "$argument" in
        --dev) name="Bircher Dev"; bundle_id=app.bircher.notes.dev ;;
        --install) install=1 ;;
        *) echo "usage: build-app.sh [--dev] [--install]" >&2; exit 2 ;;
    esac
done

first_identity() {
    security find-identity -v -p codesigning | sed -n "s/^ *[0-9]*) \([0-9A-F]\{40\}\) \"$1.*/\1/p" | head -1
}

identity=${BIRCHER_SIGN_IDENTITY:-}
[ -n "$identity" ] || identity=$(first_identity "Developer ID Application")
[ -n "$identity" ] || identity=$(first_identity "Apple Development")
[ -n "$identity" ] || identity=-

"$root/scripts/build-sidecar.sh"
"$root/scripts/fetch-llama.sh"
cd "$root"
if [ "$name" = Bircher ]; then
    APPLE_SIGNING_IDENTITY="$identity" pnpm tauri build --bundles app
else
    APPLE_SIGNING_IDENTITY="$identity" pnpm tauri build --bundles app --config "$root/src-tauri/tauri.dev.conf.json"
fi

app="$root/src-tauri/target/release/bundle/macos/$name.app"
sidecar="$app/Contents/MacOS/bircher-capture"

# The language model worker (docs/architecture.md, "Language model worker"). codesign reads each file in
# Contents/Helpers as code, so the licence text goes to Contents/Resources.
llama="$app/Contents/Helpers/llama"
rm -rf "$llama"
mkdir -p "$llama" "$app/Contents/Resources/licenses"
cp "$root/src-tauri/binaries/llama/llama-server" "$root/src-tauri/binaries/llama/"*.dylib "$llama/"
cp "$root/src-tauri/binaries/llama/LICENSE" "$app/Contents/Resources/licenses/llama.cpp.txt"

# Launch constraints: macOS starts the sidecar only when its parent and its responsible process are the app
# (docs/architecture.md, "Sidecar trust"). They need a team, so an ad hoc build has none.
team=$(codesign -dv "$app" 2>&1 | sed -n 's/^TeamIdentifier=//p')
if [ -n "$team" ] && [ "$team" != "not set" ]; then
    constraint=$(mktemp)
    cat > "$constraint" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>team-identifier</key>
    <string>$team</string>
    <key>signing-identifier</key>
    <string>$(codesign -dv "$app" 2>&1 | sed -n 's/^Identifier=//p')</string>
</dict>
</plist>
EOF
    sign() {
        codesign --force --options runtime --timestamp --entitlements "$root/src-tauri/Entitlements.plist" -s "$identity" "$@"
    }
    sign --enforce-constraint-validity --launch-constraint-parent "$constraint" \
        --launch-constraint-responsible "$constraint" "$sidecar"
    # With the hardened runtime, llama-server loads only libraries that the same team signed.
    for library in "$llama"/*.dylib; do
        codesign --force --options runtime --timestamp -s "$identity" "$library"
    done
    codesign --force --options runtime --timestamp --identifier app.bircher.llama-server -s "$identity" \
        "$llama/llama-server"
    sign "$app"
    rm "$constraint"
    if "$sidecar" check >/dev/null 2>&1; then
        echo "macOS started the sidecar for this script, so it does not enforce the launch constraints of this signature. Another program could record with the app's permissions. No app is installed." >&2
        exit 1
    fi
    echo "sidecar: macOS starts it only for the app"
else
    # An ad hoc signature has no team. With the hardened runtime, macOS then refuses the libraries.
    codesign --force -s - "$llama"/*.dylib
    codesign --force --identifier app.bircher.llama-server -s - "$llama/llama-server"
    codesign --force --options runtime --entitlements "$root/src-tauri/Entitlements.plist" -s - "$app"
fi
if ! codesign -dv "$app" 2>&1 | grep -q 'flags=.*runtime'; then
    echo "The app does not have the hardened runtime. No app is installed." >&2
    exit 1
fi
if ! "$llama/llama-server" --version >/dev/null 2>&1; then
    echo "The llama-server in the app does not start. No app is installed." >&2
    exit 1
fi
echo "language model worker: $("$llama/llama-server" --version 2>&1 | head -1)"

codesign --verify --deep --strict "$app"

# The data folder and the Keychain item follow the identifier in the program, and macOS follows the one in
# Info.plist. A dev app that says it is Bircher would open the meetings of the user.
in_program=$("$app/Contents/MacOS/bircher" --identity | cut -f1)
in_bundle=$(/usr/libexec/PlistBuddy -c "Print :CFBundleIdentifier" "$app/Contents/Info.plist")
if [ "$in_program" != "$bundle_id" ] || [ "$in_bundle" != "$bundle_id" ]; then
    echo "The app must be $bundle_id. The program says $in_program and Info.plist says $in_bundle. No app is installed." >&2
    exit 1
fi
echo "app: $app ($bundle_id)"

if [ "$install" = 1 ]; then
    if pgrep -qf "^/Applications/$name\.app/Contents/MacOS/bircher"; then
        echo "$name is running. Quit it, then run this script again." >&2
        exit 1
    fi
    if [ "$name" = Bircher ]; then
        rm -rf /Applications/Bircher.app
    else
        rm -rf "/Applications/Bircher Dev.app"
    fi
    ditto "$app" "/Applications/$name.app"
    echo "installed: /Applications/$name.app"
fi
