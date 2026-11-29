#!/usr/bin/env bash
set -euo pipefail

# Removes a user-level Askoala installation (~/.local/bin, systemd, D-Bus,
# GNOME extension). User configuration and data in ~/.config/askoala and
# ~/.local/share/askoala are preserved.

readonly BIN_PATH="${HOME}/.local/bin/askoala"
readonly SYSTEMD_UNIT="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user/askoala.service"
readonly DBUS_SERVICE="${XDG_DATA_HOME:-${HOME}/.local/share}/dbus-1/services/com.lonestack.askoala.App.service"
readonly EXT_UUID='askoala@askoala.lonestack.com'

pkill -x -f "${BIN_PATH} daemon" 2>/dev/null || true
rm -f "$BIN_PATH" "$SYSTEMD_UNIT" "$DBUS_SERVICE"

if command -v systemctl >/dev/null 2>&1; then
    systemctl --user daemon-reload 2>/dev/null || true
fi

if command -v gnome-extensions >/dev/null 2>&1 && gnome-extensions info "$EXT_UUID" >/dev/null 2>&1; then
    gnome-extensions disable "$EXT_UUID" 2>/dev/null || true
    gnome-extensions uninstall "$EXT_UUID" 2>/dev/null || true
fi

printf 'Uninstalled Askoala. User config and data were kept.\n'
