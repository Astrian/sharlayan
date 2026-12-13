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

if [[ -f "${SCRIPT_DIR}/uninstall.sh" ]]; then
    install -m 0755 "${SCRIPT_DIR}/uninstall.sh" "${OPT_DIR}/uninstall.sh"
fi

if [[ -d "${SCRIPT_DIR}/lan-auth-dist" ]]; then
    rm -rf "${OPT_DIR}/lan-auth-dist.new"
    cp -r "${SCRIPT_DIR}/lan-auth-dist" "${OPT_DIR}/lan-auth-dist.new"
    chmod -R u=rwX,go=rX "${OPT_DIR}/lan-auth-dist.new"
    rm -rf "${OPT_DIR}/lan-auth-dist"
    mv "${OPT_DIR}/lan-auth-dist.new" "${OPT_DIR}/lan-auth-dist"
fi

if [[ -d "${SCRIPT_DIR}/fonts" ]]; then
    rm -rf "${OPT_DIR}/fonts.new"
    cp -r "${SCRIPT_DIR}/fonts" "${OPT_DIR}/fonts.new"
    chmod -R u=rwX,go=rX "${OPT_DIR}/fonts.new"
    rm -rf "${OPT_DIR}/fonts"
    mv "${OPT_DIR}/fonts.new" "${OPT_DIR}/fonts"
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

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "${HOME}/.local/share/icons/hicolor" >/dev/null 2>&1 || true
fi

echo "✓ Sharlayan 已安装至 ${OPT_DIR}/sharlayan"
echo "  命令行入口: ${BIN_DIR}/sharlayan"
echo "  桌面快捷方式: ${APP_DIR}/sharlayan.desktop"
echo "  卸载方式: sharlayan uninstall（或 ${OPT_DIR}/uninstall.sh）"

ADD_TO_STEAM=0
RESTART_STEAM=0
for arg in "$@"; do
    case "$arg" in
        --add-to-steam) ADD_TO_STEAM=1 ;;
        --restart-steam)
            ADD_TO_STEAM=1
            RESTART_STEAM=1
            ;;
    esac
done

if [[ "$ADD_TO_STEAM" -eq 1 ]]; then
    if [[ "$RESTART_STEAM" -eq 1 ]]; then
        "${OPT_DIR}/sharlayan" add-to-steam --restart-steam || true
    else
        "${OPT_DIR}/sharlayan" add-to-steam || true
    fi
fi
