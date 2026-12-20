# Sourced by package_dmg.sh on an isolated GitHub-hosted macOS runner.
# Signing secrets have already been removed from the exported environment.
require_signing_inputs() {
    : "${RUNNER_TEMP:?Missing private runner temporary directory}"
    : "${MACOS_CERTIFICATE_P12_BASE64:?Missing Developer ID Application PKCS#12}"
    : "${MACOS_CERTIFICATE_PASSWORD:?Missing PKCS#12 password}"
    : "${APPLE_API_KEY_P8_BASE64:?Missing App Store Connect team key}"
    [[ $RUNNER_TEMP == /* && -d $RUNNER_TEMP ]] || die "Invalid RUNNER_TEMP"
    [[ ${APPLE_TEAM_ID:-} =~ ^[A-Z0-9]{10}$ ]] || die "Invalid APPLE_TEAM_ID"
    [[ ${APPLE_API_KEY_ID:-} =~ ^[A-Z0-9]{10}$ ]] || die "Invalid APPLE_API_KEY_ID"
    local uuid='^[[:xdigit:]]{8}-[[:xdigit:]]{4}-[[:xdigit:]]{4}-[[:xdigit:]]{4}-[[:xdigit:]]{12}$'
    [[ ${APPLE_API_ISSUER_ID:-} =~ $uuid ]] || die "Invalid APPLE_API_ISSUER_ID"
}

# Verify the cryptographic requirement on every slice, not a certificate's
# display name alone. A local signing time is not a trusted Timestamp.
verify_developer_id() {
    local product=$1 details arch
    local requirement="anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$APPLE_TEAM_ID\""
    if [[ $product == *.app ]]; then
        codesign --verify --strict --all-architectures -R "$requirement" "$product"
        for arch in arm64 x86_64; do
            details=$(codesign --display --verbose=4 --architecture "$arch" "$product" 2>&1)
            grep -q '^Timestamp=.' <<<"$details" || die "Missing secure $arch timestamp"
            grep -Eq 'flags=0x[[:xdigit:]]+\([^)]*runtime' <<<"$details" || die "Missing $arch hardened runtime"
        done
    else
        codesign --verify --strict -R "$requirement" "$product"
        details=$(codesign --display --verbose=4 "$product" 2>&1)
        grep -q '^Timestamp=.' <<<"$details" || die "Missing secure disk image timestamp"
    fi
}

# Scope all material and the cleanup trap to this subshell. Do not replace
# the user's default keychain or overwrite their keychain search list.
sign_and_notarize() (
    local app_path=$1 dmg_path=$2 private chain password identity key result status
    private=$(mktemp -d "$RUNNER_TEMP/eq-sign.XXXXXXXX")
    chain=$private/signing.keychain-db
    cleanup_signing() {
        local failed=0
        if [[ -e $chain ]]; then
            security delete-keychain "$chain" || failed=1
        fi
        rm -rf "$private" || failed=1
        if [[ $failed == 1 ]]; then
            echo "Could not clean up the signing directory" >&2
            exit 1
        fi
    }
    trap cleanup_signing EXIT
    trap 'exit 1' HUP INT TERM
    key="$private/AuthKey_$APPLE_API_KEY_ID.p8"
    (umask 077
        printf '%s' "$MACOS_CERTIFICATE_P12_BASE64" | base64 -D > "$private/signing.p12"
        printf '%s' "$APPLE_API_KEY_P8_BASE64" | base64 -D > "$key"
    )
    [[ -s $private/signing.p12 && -s $key ]] || die "Missing decoded signing material"
    password=$(openssl rand -hex 32)
    security create-keychain -p "$password" "$chain"
    security set-keychain-settings -lut 1800 "$chain"
    security unlock-keychain -p "$password" "$chain"
    security import "$private/signing.p12" -f pkcs12 -k "$chain" \
        -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign
    rm -f "$private/signing.p12"
    security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$chain" >/dev/null
    identity=$(security find-identity -v -p codesigning "$chain" | awk -v team="$APPLE_TEAM_ID" '
        $0 ~ ("\"Developer ID Application: .* \\(" team "\\)\"[[:space:]]*$") { print $2 }
    ')
    [[ $identity =~ ^[[:xdigit:]]{40}$ ]] || die "Expected one valid Developer ID Application identity for APPLE_TEAM_ID"
    codesign --force --keychain "$chain" --sign "$identity" --timestamp --options runtime "$app_path"
    verify_developer_id "$app_path"
    make_image
    codesign --keychain "$chain" --sign "$identity" --timestamp "$dmg_path"
    verify_developer_id "$dmg_path"
    security delete-keychain "$chain"

    # Submit the outermost container. The service also scans the signed app.
    result=$private/notary.json
    xcrun notarytool submit "$dmg_path" --key "$key" --key-id "$APPLE_API_KEY_ID" \
        --issuer "$APPLE_API_ISSUER_ID" --wait --output-format json > "$result"
    status=$(plutil -extract status raw -o - "$result")
    [[ $status == Accepted ]] || die "Apple did not accept the disk image for notarization"
    xcrun stapler staple "$dmg_path"
    xcrun stapler validate "$dmg_path"
    verify_developer_id "$dmg_path"
    spctl --assess --type open --context context:primary-signature --verbose=4 "$dmg_path"
)
