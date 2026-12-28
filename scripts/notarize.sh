#!/bin/sh
# Sends the built app to the notary service of Apple and puts the ticket in the app. With a ticket, the app
# opens on another Mac with no "Open Anyway". Run scripts/build-app.sh first.
#
# This sends a copy of the app to Apple. It needs the credentials of an Apple Developer account in the Keychain.
# Store them one time. The command asks for the Apple ID, the team ID and an app-specific password:
#     xcrun notarytool store-credentials bircher-notary
# BIRCHER_NOTARY_PROFILE names another profile.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
bundle="$root/src-tauri/target/release/bundle/macos"
app="$bundle/Bircher.app"
profile=${BIRCHER_NOTARY_PROFILE:-bircher-notary}

if [ ! -d "$app" ]; then
    echo "No app at $app. Run scripts/build-app.sh first." >&2
    exit 1
fi
codesign --verify --deep --strict "$app"
if ! codesign -dv --verbose=2 "$app" 2>&1 | grep -q '^Authority=Developer ID Application'; then
    echo "The notary service takes only an app with a Developer ID Application signature." >&2
    exit 1
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
ditto -c -k --keepParent "$app" "$work/Bircher.zip"
xcrun notarytool submit "$work/Bircher.zip" --keychain-profile "$profile" --wait | tee "$work/notary.log"
if ! grep -q 'status: Accepted' "$work/notary.log"; then
    echo "The notary service did not accept the app, or the profile \"$profile\" is not in the Keychain." >&2
    echo "For the reasons: xcrun notarytool log <submission id> --keychain-profile $profile" >&2
    exit 1
fi
xcrun stapler staple "$app"
xcrun stapler validate "$app"
spctl --assess --type execute -vv "$app"

# The copy for other people: the app with its ticket.
rm -f "$bundle/Bircher.zip"
ditto -c -k --keepParent "$app" "$bundle/Bircher.zip"
echo "notarized: $bundle/Bircher.zip"
