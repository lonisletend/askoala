#!/usr/bin/env bash
set -euo pipefail

# User-level installer bundled inside askoala-vX.Y.Z-linux-x86_64.tar.gz.
# Installs the binary, systemd user unit, D-Bus activation file, and GNOME
# Shell extension into the current user's XDG directories (no root needed).

readonly PACKAGE_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
readonly BIN_DIR="${HOME}/.local/bin"
readonly SYSTEMD_DIR="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user"
readonly DBUS_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}/dbus-1/services"
readonly BIN_PATH="${BIN_DIR}/askoala"
readonly EXT_UUID='askoala@askoala.lonestack.com'
readonly EXT_ZIP="${PACKAGE_DIR}/share/askoala/${EXT_UUID}.shell-extension.zip"

install -d -m 0755 "$BIN_DIR" "$SYSTEMD_DIR" "$DBUS_DIR"

# Atomic binary replacement so a running daemon binary is never corrupted.
readonly TMP_BIN="${BIN_PATH}.new.$$"
install -m 0755 "${PACKAGE_DIR}/bin/askoala" "$TMP_BIN"
mv -f "$TMP_BIN" "$BIN_PATH"

sed "s|/usr/bin/askoala|${BIN_PATH}|g" \
    "${PACKAGE_DIR}/share/systemd/user/askoala.service" >"${SYSTEMD_DIR}/askoala.service"
sed "s|/usr/bin/askoala|${BIN_PATH}|g" \
    "${PACKAGE_DIR}/share/dbus-1/services/com.lonestack.askoala.App.service" \
    >"${DBUS_DIR}/com.lonestack.askoala.App.service"

if command -v systemctl >/dev/null 2>&1; then
    systemctl --user daemon-reload 2>/dev/null || true
    systemctl --user disable askoala.service 2>/dev/null || true
fi

if [[ -f "$EXT_ZIP" ]] && command -v gnome-extensions >/dev/null 2>&1; then
    gnome-extensions install --force "$EXT_ZIP"
    gnome-extensions enable "$EXT_UUID" 2>/dev/null || true
fi

printf 'Installed Askoala to %s\n' "$BIN_PATH"
if [[ "${ASKOALA_NO_RESTART:-0}" != '1' ]] && pkill -x -f "${BIN_PATH} daemon" 2>/dev/null; then
    printf 'Stopped the previous daemon so the new version takes over.\n'
fi
printf 'If the GNOME extension was upgraded, log out and back in once to load it.\n'
