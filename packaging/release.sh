#!/usr/bin/env bash
set -euo pipefail

# Builds release artifacts into dist/:
#   - askoala-v<version>-linux-<arch>.tar.gz  (user-level bundle with install.sh)
#   - askoala@askoala.lonestack.com.shell-extension.zip
#   - askoala-<version>-1.<dist>.<arch>.rpm   (when --with-rpm or rpmbuild is present)
#   - SHA256SUMS
#
# Options:
#   --skip-build   Reuse existing target/release/askoala
#   --with-rpm     Fail if rpmbuild is unavailable
#   --no-rpm       Skip RPM generation

readonly REPO_ROOT=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
readonly DIST_DIR="${REPO_ROOT}/dist"
readonly EXT_UUID='askoala@askoala.lonestack.com'
readonly ARCH=$(uname -m)

SKIP_BUILD=false
RPM_MODE="auto"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --skip-build) SKIP_BUILD=true ;;
        --with-rpm) RPM_MODE="require" ;;
        --no-rpm) RPM_MODE="skip" ;;
        *) printf 'Unknown argument: %s\n' "$1" >&2; exit 2 ;;
    esac
    shift
done

cd "$REPO_ROOT"

readonly VERSION=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)
if [[ -z "$VERSION" ]]; then
    printf 'Failed to read [workspace.package].version from Cargo.toml\n' >&2
    exit 1
fi

if [[ "$SKIP_BUILD" == false ]]; then
    cargo build --release -p askoala-app
fi

readonly BIN_SRC="${REPO_ROOT}/target/release/askoala"
if [[ ! -x "$BIN_SRC" ]]; then
    printf 'Release binary not found at %s\n' "$BIN_SRC" >&2
    exit 1
fi

rm -rf "$DIST_DIR"
mkdir -p "$DIST_DIR"

readonly WORK=$(mktemp -d)
trap 'rm -rf -- "$WORK"' EXIT

readonly STRIPPED_BIN="${WORK}/askoala"
cp "$BIN_SRC" "$STRIPPED_BIN"
if command -v strip >/dev/null 2>&1; then
    strip --strip-unneeded "$STRIPPED_BIN" || true
fi

# Pack the GNOME Shell extension into a standalone zip.
readonly EXT_STAGE="${WORK}/ext"
mkdir -p "$EXT_STAGE"
cp extensions/gnome/extension.js extensions/gnome/metadata.json "$EXT_STAGE/"
(
    cd "$EXT_STAGE"
    if command -v gnome-extensions >/dev/null 2>&1; then
        gnome-extensions pack --force --out-dir="$DIST_DIR"
    else
        zip -q -j "${DIST_DIR}/${EXT_UUID}.shell-extension.zip" extension.js metadata.json
    fi
)
readonly EXT_ZIP="${DIST_DIR}/${EXT_UUID}.shell-extension.zip"

# Assemble user-level tar.gz bundle.
readonly BUNDLE_NAME="askoala-v${VERSION}-linux-${ARCH}"
readonly BUNDLE_DIR="${WORK}/${BUNDLE_NAME}"
install -D -m 0755 "$STRIPPED_BIN" "${BUNDLE_DIR}/bin/askoala"
install -D -m 0644 "$EXT_ZIP" "${BUNDLE_DIR}/share/askoala/${EXT_UUID}.shell-extension.zip"
install -D -m 0644 packaging/systemd/askoala.service "${BUNDLE_DIR}/share/systemd/user/askoala.service"
install -D -m 0644 packaging/dbus/com.lonestack.askoala.App.service \
    "${BUNDLE_DIR}/share/dbus-1/services/com.lonestack.askoala.App.service"
install -D -m 0755 packaging/install.sh "${BUNDLE_DIR}/install.sh"
install -D -m 0755 packaging/uninstall.sh "${BUNDLE_DIR}/uninstall.sh"
install -D -m 0644 LICENSE "${BUNDLE_DIR}/LICENSE"
install -D -m 0644 README.md "${BUNDLE_DIR}/README.md"

tar -C "$WORK" -czf "${DIST_DIR}/${BUNDLE_NAME}.tar.gz" "$BUNDLE_NAME"

# Build Fedora RPM if requested or available.
if [[ "$RPM_MODE" != "skip" ]]; then
    if command -v rpmbuild >/dev/null 2>&1; then
        readonly RPM_TOP="${WORK}/rpmbuild"
        mkdir -p "${RPM_TOP}"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}
        rpmbuild -bb \
            --define "_topdir ${RPM_TOP}" \
            --define "_askoala_version ${VERSION}" \
            --define "_askoala_bin ${STRIPPED_BIN}" \
            --define "_askoala_src ${REPO_ROOT}" \
            packaging/rpm/askoala.spec
        find "${RPM_TOP}/RPMS" -type f -name '*.rpm' -exec cp {} "$DIST_DIR/" \;
    elif [[ "$RPM_MODE" == "require" ]]; then
        printf 'rpmbuild not found (install rpm-build)\n' >&2
        exit 1
    else
        printf 'rpmbuild not found; skipping RPM package.\n' >&2
    fi
fi

(
    cd "$DIST_DIR"
    sha256sum -- * > SHA256SUMS
)

printf 'Release artifacts written to %s:\n' "$DIST_DIR"
ls -lh "$DIST_DIR"
