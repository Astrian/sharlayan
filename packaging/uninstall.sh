#!/usr/bin/env bash
# User-space uninstaller for Sharlayan on SteamOS / Bazzite / Linux desktops (no root required).
# Preserves FF14 game files by default; pass --purge to also wipe launcher config, session & Proton prefix.

set -euo pipefail

OPT_DIR="${HOME}/.local/opt/sharlayan"
BIN_LINK="${HOME}/.local/bin/sharlayan"
DESKTOP_FILE="${HOME}/.local/share/applications/sharlayan.desktop"
ICON_FILE="${HOME}/.local/share/icons/hicolor/scalable/apps/sharlayan.svg"
CONFIG_DIR="${XDG_CONFIG_HOME:-${HOME}/.config}/sharlayan"
DATA_DIR="${XDG_DATA_HOME:-${HOME}/.local/share}/sharlayan"
CACHE_DIR="${XDG_CACHE_HOME:-${HOME}/.cache}/sharlayan"
SHARLAYAN_HOME="${HOME}/.sharlayan"

# Prefer the native Rust uninstaller when available (handles lossless Steam shortcuts.vdf removal).
if [[ -x "${OPT_DIR}/sharlayan" ]] && "${OPT_DIR}/sharlayan" uninstall --help >/dev/null 2>&1; then
    exec "${OPT_DIR}/sharlayan" uninstall "$@"
fi

PURGE=0
ASSUME_YES=0

usage() {
    cat <<'EOF'
Sharlayan 卸载脚本（无需 root 权限）

用法:
  uninstall.sh [--purge] [--yes]

选项:
  --purge     额外安全销毁登录会话并清理配置、缓存、Proton Prefix 与 SDO 组件（绝不删除游戏本体目录）
  --yes, -y   跳过交互式确认提示
  -h, --help  显示帮助信息
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --purge)
            PURGE=1
            shift
            ;;
        --yes|-y)
            ASSUME_YES=1
            shift
            ;;
        --restart-steam)
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "错误: 未知参数 '$1'（运行 --help 查看帮助）" >&2
            exit 1
            ;;
    esac
done

echo "即将卸载 Sharlayan 启动器（备用脚本模式）："
echo "  - 安装目录与命令行入口: ${OPT_DIR}, ${BIN_LINK}"
echo "  - 桌面快捷方式与图标: ${DESKTOP_FILE}, ${ICON_FILE}"
if [[ "$PURGE" -eq 1 ]]; then
    echo "  - [--purge] 安全销毁登录会话并清理配置/数据/缓存/Proton Prefix/SDO 组件"
fi
echo "  - 绝不删除游戏本体目录 (${SHARLAYAN_HOME}/game_bin 及已配置的外部游戏目录)"

if [[ "$ASSUME_YES" -ne 1 ]]; then
    if [[ ! -t 0 ]]; then
        echo "错误: 非交互终端下卸载需要显式传入 --yes 参数确认" >&2
        exit 1
    fi
    read -r -p "确认继续卸载？[y/N] " REPLY
    case "$REPLY" in
        y|Y|yes|YES) ;;
        *)
            echo "已取消卸载。"
            exit 0
            ;;
    esac
fi

rm -f "$BIN_LINK" "$DESKTOP_FILE" "$ICON_FILE"
rm -rf "$OPT_DIR"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "${HOME}/.local/share/applications" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "${HOME}/.local/share/icons/hicolor" >/dev/null 2>&1 || true
fi

if [[ "$PURGE" -eq 1 ]]; then
    SESSION_FILE="${DATA_DIR}/session-cn.json"
    if [[ -f "$SESSION_FILE" ]]; then
        SZ="$(wc -c < "$SESSION_FILE" | tr -d '[:space:]')"
        if [[ -n "$SZ" && "$SZ" -gt 0 ]]; then
            dd if=/dev/zero of="$SESSION_FILE" bs=1 count="$SZ" conv=notrunc status=none 2>/dev/null || true
        fi
        rm -f "$SESSION_FILE"
    fi
    rm -rf "$CONFIG_DIR" "$DATA_DIR" "$CACHE_DIR" "${SHARLAYAN_HOME}/prefix" "${SHARLAYAN_HOME}/sdo"
    rmdir "$SHARLAYAN_HOME" 2>/dev/null || true
fi

echo "✓ Sharlayan 已卸载完成。"
