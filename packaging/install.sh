#!/usr/bin/env bash
# User-space installer for Sharlayan on SteamOS / Bazzite / Linux desktops (no root required).

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
OPT_DIR="${HOME}/.local/opt/sharlayan"
BIN_DIR="${HOME}/.local/bin"
APP_DIR="${HOME}/.local/share/applications"
ICON_DIR="${HOME}/.local/share/icons/hicolor/scalable/apps"

mkdir -p "$OPT_DIR" "$BIN_DIR" "$APP_DIR" "$ICON_DIR"

install -m 0755 "${SCRIPT_DIR}/sharlayan" "${OPT_DIR}/sharlayan.new"
mv -f "${OPT_DIR}/sharlayan.new" "${OPT_DIR}/sharlayan"

if [[ -d "${SCRIPT_DIR}/lan-auth-dist" ]]; then
    rm -rf "${OPT_DIR}/lan-auth-dist.new"
    cp -r "${SCRIPT_DIR}/lan-auth-dist" "${OPT_DIR}/lan-auth-dist.new"
    chmod -R u=rwX,go=rX "${OPT_DIR}/lan-auth-dist.new"
    rm -rf "${OPT_DIR}/lan-auth-dist"
    mv "${OPT_DIR}/lan-auth-dist.new" "${OPT_DIR}/lan-auth-dist"
fi

ln -sfn "${OPT_DIR}/sharlayan" "${BIN_DIR}/sharlayan"

if [[ -f "${SCRIPT_DIR}/sharlayan.svg" ]]; then
    install -m 0644 "${SCRIPT_DIR}/sharlayan.svg" "${ICON_DIR}/sharlayan.svg"
fi

if [[ -f "${SCRIPT_DIR}/sharlayan.desktop" ]]; then
    sed "s|^Exec=sharlayan$|Exec=${OPT_DIR}/sharlayan|" "${SCRIPT_DIR}/sharlayan.desktop" \
        > "${APP_DIR}/sharlayan.desktop"
    chmod 0644 "${APP_DIR}/sharlayan.desktop"
fi

echo "✓ Sharlayan 已安装至 ${OPT_DIR}/sharlayan"
echo "  命令行入口: ${BIN_DIR}/sharlayan"
echo "  桌面快捷方式: ${APP_DIR}/sharlayan.desktop"

if [[ "${1:-}" == "--add-to-steam" ]]; then
    "${OPT_DIR}/sharlayan" add-to-steam || true
fi
