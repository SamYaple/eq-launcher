#!/bin/bash
# Run on a native Apple Silicon runner. Only SIGN_MACOS=true requests
# Developer ID signing and notarization. Local builds default to ad hoc.
set +x
set -euo pipefail
export -n MACOS_CERTIFICATE_P12_BASE64 MACOS_CERTIFICATE_PASSWORD APPLE_API_KEY_P8_BASE64
export -n APPLE_API_KEY_ID APPLE_API_ISSUER_ID APPLE_TEAM_ID
die() { echo "package_dmg: $*" >&2; exit 1; }

[[ $# == 3 ]] || die "Usage: $0 arm64-bin x86_64-bin /absolute/output.dmg"
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || die "Requires Apple Silicon macOS"
tools=$(cd "$(dirname "$0")" && pwd -P)
case ${SIGN_MACOS-false} in
    true)
        source "$tools/macos/signing.sh"
        require_signing_inputs
        ;;
    false) SIGN_MACOS=false ;;
    *) die "SIGN_MACOS must be true or false" ;;
esac
: "${EQ_LAUNCHER_COMMIT:?Set EQ_LAUNCHER_COMMIT to the build commit}"
: "${NOTICES:?Set NOTICES to the distribution notices directory}"
[[ $EQ_LAUNCHER_COMMIT =~ ^[0-9a-f]{40}$ ]] || die "Invalid build commit"
arm=$1
intel=$2
output=$3
[[ $output == /*.dmg && ! -e $output && ! -L $output ]] || die "Expected a new absolute .dmg path"
for file in "$arm" "$intel"; do
    [[ -f $file && -s $file && ! -L $file ]] || die "Expected a regular binary: $file"
done
[[ $(lipo -archs "$arm") == arm64 ]] || die "Expected a thin arm64 binary first"
[[ $(lipo -archs "$intel") == x86_64 ]] || die "Expected a thin x86_64 binary second"
[[ -d $NOTICES && ! -L $NOTICES ]] || die "Invalid notices directory"
notices=$(cd "$NOTICES" && pwd -P)
[[ -n $(find "$notices" -type f -size +0c -print) ]] || die "Empty notices"
[[ -z $(find "$notices" ! -type f ! -type d -print) ]] || die "Refusing links or special files in notices"

version=$(awk -F'"' '
    /^\[/ { package_section = ($0 == "[workspace.package]") }
    package_section && /^version *= *"/ { print $2 }
' "$tools/../Cargo.toml")
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?$ ]] || die "Invalid Cargo version"
[[ -z ${TAG:-} || $TAG == "v$version" ]] || die "Release tag differs from Cargo version"

parent=$(dirname "$output")
mkdir -p "$parent"
parent=$(cd "$parent" && pwd -P)
[[ $parent/ != "$notices/"* ]] || die "Output must be outside NOTICES"
work=$(mktemp -d "$parent/.eq-dmg.XXXXXXXX")
mount=$work/mounted
attached=0
cleanup() {
    if [[ $attached == 1 ]]; then
        hdiutil detach "$mount" || hdiutil detach -force "$mount" || return 1
    fi
    rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

app="$work/volume/EQ Launcher.app"
binary="$app/Contents/MacOS/eq-launcher"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$mount" "$work/home/config"
ln -s /Applications "$work/volume/Applications"
ditto --norsrc --noextattr --noqtn "$notices" "$app/Contents/Resources/Notices"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>eq-launcher</string>
  <key>CFBundleIdentifier</key><string>net.p99loginproxy.eq-launcher</string>
  <key>CFBundleName</key><string>EQ Launcher</string>
  <key>CFBundleDisplayName</key><string>EQ Launcher</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleShortVersionString</key><string>${version%%-*}</string>
  <key>CFBundleVersion</key><string>${version%%-*}</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST
plutil -lint "$app/Contents/Info.plist"
lipo -create "$arm" "$intel" -output "$binary"
chmod 755 "$binary"
# Both architectures must work without a Homebrew installation.
otool -arch all -L "$binary" | awk '
    /^\t/ && $1 !~ /^\/(System\/Library|usr\/lib)\// {
        print "Unexpected dynamic dependency: " $0 > "/dev/stderr"
        bad = 1
    }
    END { exit bad }
'
image=$work/launcher.dmg
make_image() {
    hdiutil create -quiet -volname "EQ Launcher" -srcfolder "$work/volume" -fs HFS+ -format UDZO "$image"
}
if [[ $SIGN_MACOS == true ]]; then
    sign_and_notarize "$app" "$image"
else
    codesign --force --sign - --timestamp=none "$app"
    codesign --verify --strict --all-architectures "$app"
    make_image
    codesign --sign - --timestamp=none "$image"
fi
unset MACOS_CERTIFICATE_P12_BASE64 MACOS_CERTIFICATE_PASSWORD APPLE_API_KEY_P8_BASE64
codesign --verify "$image"
hdiutil verify "$image"
hdiutil attach -readonly -nobrowse -noautoopen -mountpoint "$mount" "$image"
attached=1
copy="$mount/EQ Launcher.app"
exe="$copy/Contents/MacOS/eq-launcher"
[[ -x $exe && $(readlink "$mount/Applications") == /Applications ]] || die "Incomplete mounted image"
codesign --verify --strict --all-architectures "$copy"
if [[ $SIGN_MACOS == true ]]; then
    verify_developer_id "$copy"
    spctl --assess --type execute --verbose=4 "$copy"
fi
lipo "$exe" -verify_arch arm64 x86_64
cmp "$binary" "$exe"
diff -r "$notices" "$copy/Contents/Resources/Notices"
expected="eq-launcher $version (git $EQ_LAUNCHER_COMMIT, aarch64-apple-darwin)"
xcrun swift "$tools/macos/smoke.swift" "$exe" "$expected" "$work/home"
# The GUI or Spotlight may briefly retain a handle after the smoke test.
for delay in 1 2 4 8 0; do
    if hdiutil detach "$mount"; then break; fi
    [[ $delay != 0 ]] || die "Verified disk image remained busy"
    sleep "$delay"
done
attached=0

# Publish only a verified image. The temporary directory is on the same volume.
ln "$image" "$output"
echo "Verified universal disk image: $output"
