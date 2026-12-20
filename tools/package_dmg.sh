#!/bin/bash
# prepare ARM INTEL VOLUME creates the unsigned, disposable app layout.
# verify VOLUME DMG checks the mounted Developer ID build after signing.
# ARM INTEL OUTPUT.dmg remains available for local ad hoc testing.
set -euo pipefail
die() { echo "package_dmg: $*" >&2; exit 1; }
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || die "Requires Apple Silicon macOS"
[[ ${SIGN_MACOS-false} == false ]] || die "Use the shared signing action for Developer ID"
tools=$(cd "$(dirname "$0")" && pwd -P)
: "${EQ_LAUNCHER_COMMIT:?Set EQ_LAUNCHER_COMMIT to the build commit}"
: "${NOTICES:?Set NOTICES to the distribution notices directory}"
[[ $EQ_LAUNCHER_COMMIT =~ ^[0-9a-f]{40}$ ]] || die "Invalid build commit"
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

case ${1:-} in
    prepare)
        [[ $# == 4 ]] || die "Usage: $0 prepare ARM INTEL VOLUME"
        mode=prepare
        arm=$2 intel=$3 volume=$4
        [[ $volume == /* && ! -e $volume && ! -L $volume ]] || die "Expected a new absolute volume directory"
        ;;
    verify)
        [[ $# == 3 ]] || die "Usage: $0 verify VOLUME IMAGE.dmg"
        mode=verify
        volume=$2 image=$3
        [[ $volume == /* && -d $volume && ! -L $volume ]] || die "Missing signed volume folder"
        [[ $image == /*.dmg && -s $image && ! -L $image ]] || die "Missing signed image"
        [[ ${APPLE_TEAM_ID:-} =~ ^[A-Z0-9]{10}$ ]] || die "Invalid APPLE_TEAM_ID"
        parent=$(dirname "$image")
        ;;
    *)
        [[ $# == 3 ]] || die "Usage: $0 ARM INTEL OUTPUT.dmg"
        mode=adhoc
        arm=$1 intel=$2 output=$3
        [[ $output == /*.dmg && ! -e $output && ! -L $output ]] || die "Expected a new absolute .dmg path"
        parent=$(dirname "$output")
        mkdir -p "$parent"
        ;;
esac
if [[ $mode != prepare ]]; then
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
    mkdir -p "$mount" "$work/home/config"
    if [[ $mode == adhoc ]]; then
        volume=$work/volume
        image=$work/launcher.dmg
    fi
fi

app="$volume/EQ Launcher.app"
binary="$app/Contents/MacOS/eq-launcher"
prepare_volume() {
    local file parent
    for file in "$arm" "$intel"; do
        [[ -f $file && -s $file && ! -L $file ]] || die "Expected a regular binary: $file"
    done
    [[ $(lipo -archs "$arm") == arm64 ]] || die "Expected a thin arm64 binary first"
    [[ $(lipo -archs "$intel") == x86_64 ]] || die "Expected a thin x86_64 binary second"
    parent=$(cd "$(dirname "$volume")" && pwd -P)
    [[ $parent/ != "$notices/"* ]] || die "Volume must be outside NOTICES"
    mkdir "$volume"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    ln -s /Applications "$volume/Applications"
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
}

if [[ $mode == prepare ]]; then
    prepare_volume
    exit 0
elif [[ $mode == adhoc ]]; then
    prepare_volume
    codesign --force --sign - --timestamp=none "$app"
    codesign --verify --strict --all-architectures "$app"
    hdiutil create -quiet -volname "EQ Launcher" -srcfolder "$volume" -fs HFS+ -format UDZO "$image"
    codesign --sign - --timestamp=none "$image"
else
    requirement="anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$APPLE_TEAM_ID\""
    codesign --verify --strict -R="$requirement" "$image"
    xcrun stapler validate "$image"
    spctl --assess --type open --context context:primary-signature --verbose=4 "$image"
fi
codesign --verify "$image"
hdiutil verify "$image"
hdiutil attach -readonly -nobrowse -noautoopen -mountpoint "$mount" "$image"
attached=1
copy="$mount/EQ Launcher.app"
exe="$copy/Contents/MacOS/eq-launcher"
[[ -x $exe && $(readlink "$mount/Applications") == /Applications ]] || die "Incomplete mounted image"
codesign --verify --strict --all-architectures "$copy"
if [[ $mode == verify ]]; then
    codesign --verify --deep --strict --all-architectures -R="$requirement" "$copy"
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

if [[ $mode == adhoc ]]; then ln "$image" "$output"; fi
echo "Verified universal disk image"
