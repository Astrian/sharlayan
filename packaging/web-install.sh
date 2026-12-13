#!/usr/bin/env bash
# Sharlayan one-line online installer for SteamOS / Bazzite / Linux handhelds & desktops.
# Usage:
#   curl -fsSL https://astrian.link/sharlayan.sh | bash
#   curl -fsSL https://sharlayan.astrianzheng.cn/install.sh | bash
#   curl -fsSL https://sharlayan.astrianzheng.cn/install.sh | bash -s -- --add-to-steam
#
# Security:
#   1. Fetches signed latest.json + latest.json.sig (Bitiful CDN primary -> GitHub Releases fallback).
#   2. Verifies Ed25519 signature against the embedded official release public key BEFORE parsing JSON.
#   3. Verifies downloaded tarball SHA-256 against the signed manifest BEFORE unpacking.

set -euo pipefail

DEFAULT_BASE_URL="https://sharlayan.astrianzheng.cn"
DEFAULT_CHANNEL="beta"
GITHUB_LATEST_BASE="https://github.com/Astrian/sharlayan/releases/latest/download"
OFFICIAL_PUBKEY_HEX="3d2f62407954b9cd5c612434119b76da578942b06afd142a2456d53394402a1e"

BASE_URL="${SHARLAYAN_UPDATE_BASE:-$DEFAULT_BASE_URL}"
CHANNEL="${SHARLAYAN_UPDATE_CHANNEL:-$DEFAULT_CHANNEL}"
PUBKEY_HEX="${SHARLAYAN_RELEASE_ED25519_PUBKEY:-$OFFICIAL_PUBKEY_HEX}"
ADD_TO_STEAM="auto"
RESTART_STEAM=0
ASSUME_YES=0

usage() {
    cat <<'EOF'
Sharlayan 在线安装脚本（无需 root 权限）

用法:
  curl -fsSL https://astrian.link/sharlayan.sh | bash
  curl -fsSL https://sharlayan.astrianzheng.cn/install.sh | bash
  curl -fsSL https://sharlayan.astrianzheng.cn/install.sh | bash -s -- [选项]

选项:
  --add-to-steam     跳过询问，自动将 Sharlayan 与全套封面添加至 Steam 游戏库
  --no-steam         跳过询问，不添加到 Steam 游戏库
  --restart-steam    与 --add-to-steam 联用，安全重启运行中的 Steam 以立即生效
  -y, --yes          非交互确认所有默认选项（默认添加到 Steam 游戏库）
  --channel <名称>   指定发布通道（默认: beta）
  --base-url <URL>   自定义主分发域名（默认: https://sharlayan.astrianzheng.cn）
  -h, --help         显示帮助信息
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --add-to-steam)
            ADD_TO_STEAM="1"
            shift
            ;;
        --no-steam)
            ADD_TO_STEAM="0"
            RESTART_STEAM=0
            shift
            ;;
        --restart-steam)
            ADD_TO_STEAM="1"
            RESTART_STEAM=1
            shift
            ;;
        -y|--yes)
            ASSUME_YES=1
            shift
            ;;
        --channel)
            CHANNEL="${2:-}"
            shift 2
            ;;
        --base-url)
            BASE_URL="${2:-}"
            shift 2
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

BASE_URL="${BASE_URL%/}"

if [[ "$(uname -s)" != "Linux" ]]; then
    echo "错误: Sharlayan 仅支持 Linux 系统（当前: $(uname -s)）" >&2
    exit 1
fi

ARCH="$(uname -m)"
if [[ "$ARCH" != "x86_64" ]]; then
    echo "错误: 当前仅提供 Linux x86_64 发行包（当前架构: ${ARCH}）" >&2
    exit 1
fi

for cmd in curl tar sha256sum python3 openssl; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "错误: 缺少必要系统工具 '$cmd'，请安装后重试。" >&2
        exit 1
    fi
done

if ! [[ "$PUBKEY_HEX" =~ ^[0-9a-fA-F]{64}$ ]]; then
    echo "错误: 发布公钥格式无效（需要 64 位十六进制 Ed25519 公钥）。" >&2
    exit 1
fi

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sharlayan-install.XXXXXX")"
cleanup() {
    rm -rf "$WORK_DIR"
}
trap cleanup EXIT

PUB_DER="${WORK_DIR}/release-pub.der"
python3 - "$PUBKEY_HEX" "$PUB_DER" <<'PY'
import sys
pub_hex, out_path = sys.argv[1], sys.argv[2]
spki_prefix = bytes.fromhex("302a300506032b6570032100")
with open(out_path, "wb") as f:
    f.write(spki_prefix + bytes.fromhex(pub_hex))
PY

MANIFEST_PATH="${WORK_DIR}/latest.json"
SIG_PATH="${WORK_DIR}/latest.json.sig"

fetch_and_verify_manifest() {
    local label="$1"
    local manifest_url="$2"
    local sig_url="$3"
    local connect_timeout="$4"
    local max_time="$5"

    echo "==> 正在从 ${label} 获取签名更新清单 (${CHANNEL})..."
    if ! curl -fsSL --proto '=https' --tlsv1.2 --connect-timeout "$connect_timeout" --max-time "$max_time" \
        "$manifest_url" -o "$MANIFEST_PATH"; then
        return 1
    fi
    if ! curl -fsSL --proto '=https' --tlsv1.2 --connect-timeout "$connect_timeout" --max-time "$max_time" \
        "$sig_url" -o "$SIG_PATH"; then
        return 1
    fi
    if ! openssl pkeyutl -verify -pubin -keyform DER -inkey "$PUB_DER" -rawin \
        -in "$MANIFEST_PATH" -sigfile "$SIG_PATH" >/dev/null 2>&1; then
        echo "警告: ${label} 的清单 Ed25519 签名校验失败，已拒绝信任！" >&2
        return 1
    fi
    echo "✓ ${label} 清单 Ed25519 签名校验通过"
    return 0
}

if ! fetch_and_verify_manifest \
    "Bitiful CDN" \
    "${BASE_URL}/${CHANNEL}/latest.json" \
    "${BASE_URL}/${CHANNEL}/latest.json.sig" \
    8 20; then
    echo "==> 主源不可用，正在尝试 GitHub Releases 回退源..."
    if ! fetch_and_verify_manifest \
        "GitHub Releases" \
        "${GITHUB_LATEST_BASE}/${CHANNEL}-latest.json" \
        "${GITHUB_LATEST_BASE}/${CHANNEL}-latest.json.sig" \
        12 25; then
        echo "错误: 无法从主源或回退源获取有效的签名更新清单。" >&2
        exit 1
    fi
fi

META_FILE="${WORK_DIR}/asset.meta"
python3 - "$MANIFEST_PATH" "$CHANNEL" "$META_FILE" <<'PY'
import json
import sys

manifest_path, expected_channel, out_path = sys.argv[1], sys.argv[2], sys.argv[3]
with open(manifest_path, "r", encoding="utf-8") as f:
    doc = json.load(f)

if doc.get("schema") != 1:
    raise SystemExit(f"不支持的清单 schema: {doc.get('schema')}")
if doc.get("channel") != expected_channel:
    raise SystemExit(f"清单通道不匹配: expected={expected_channel}, got={doc.get('channel')}")

version = str(doc.get("version") or "").strip()
tag = str(doc.get("tag") or "").strip()
if not version or not tag:
    raise SystemExit("清单缺少 version/tag 字段")

tar_asset = None
for a in doc.get("assets") or []:
    kind = str(a.get("kind") or "").lower()
    arch = str(a.get("arch") or "").lower()
    if kind == "tarball" and arch in ("", "x86_64"):
        tar_asset = a
        break

if not tar_asset:
    raise SystemExit("清单中未找到 Linux x86_64 tarball 安装包")

sha256 = str(tar_asset.get("sha256") or "").strip().lower()
name = str(tar_asset.get("name") or "").strip()
urls = [u for u in (tar_asset.get("urls") or []) if isinstance(u, str) and u.startswith("https://")]
if len(sha256) != 64 or not name or not urls:
    raise SystemExit("tarball 资产元数据不完整")

with open(out_path, "w", encoding="utf-8") as f:
    f.write(f"{version}\n{tag}\n{name}\n{sha256}\n")
    for u in urls:
        f.write(f"{u}\n")
PY

mapfile -t META_LINES < "$META_FILE"
VERSION="${META_LINES[0]}"
TAG="${META_LINES[1]}"
ASSET_NAME="${META_LINES[2]}"
EXPECTED_SHA256="${META_LINES[3]}"
ASSET_URLS=("${META_LINES[@]:4}")

ARCHIVE_PATH="${WORK_DIR}/${ASSET_NAME}"
DOWNLOADED=0
for URL in "${ASSET_URLS[@]}"; do
    echo "==> 正在下载 Sharlayan v${VERSION} (${ASSET_NAME})..."
    if curl -fL --proto '=https' --tlsv1.2 --retry 3 --retry-delay 2 --connect-timeout 15 --max-time 300 \
        "$URL" -o "$ARCHIVE_PATH"; then
        ACTUAL_SHA256="$(sha256sum "$ARCHIVE_PATH" | awk '{print $1}')"
        if [[ "$ACTUAL_SHA256" == "$EXPECTED_SHA256" ]]; then
            echo "✓ 安装包 SHA-256 校验通过 (${ACTUAL_SHA256:0:16}...)"
            DOWNLOADED=1
            break
        else
            echo "警告: 下载产物 SHA-256 不匹配（expected=${EXPECTED_SHA256}, got=${ACTUAL_SHA256}），尝试下一个镜像..." >&2
            rm -f "$ARCHIVE_PATH"
        fi
    else
        echo "警告: 从 ${URL} 下载失败，尝试下一个镜像..." >&2
        rm -f "$ARCHIVE_PATH"
    fi
done

if [[ "$DOWNLOADED" -ne 1 ]]; then
    echo "错误: 所有镜像下载或校验均失败，安装已中止。" >&2
    exit 1
fi

EXTRACT_DIR="${WORK_DIR}/extract"
mkdir -p "$EXTRACT_DIR"
tar -xzf "$ARCHIVE_PATH" -C "$EXTRACT_DIR"

BUNDLE_DIR="${EXTRACT_DIR}/sharlayan"
if [[ ! -x "${BUNDLE_DIR}/install.sh" ]]; then
    echo "错误: 安装包内缺少可执行的 install.sh" >&2
    exit 1
fi

if [[ "$ADD_TO_STEAM" == "auto" ]]; then
    if [[ "$ASSUME_YES" -eq 1 ]]; then
        ADD_TO_STEAM="1"
    elif (exec </dev/tty >/dev/tty) 2>/dev/null; then
        echo
        printf '是否将 Sharlayan 与封面图添加到 Steam 游戏库？[Y/n] ' > /dev/tty
        REPLY_STEAM=""
        if IFS= read -r REPLY_STEAM < /dev/tty; then
            case "$REPLY_STEAM" in
                ""|[Yy]|[Yy][Ee][Ss])
                    ADD_TO_STEAM="1"
                    ;;
                *)
                    ADD_TO_STEAM="0"
                    ;;
            esac
        else
            ADD_TO_STEAM="0"
        fi
    else
        ADD_TO_STEAM="0"
        echo "提示: 当前为非交互终端，跳过 Steam 游戏库快捷方式添加（可稍后在应用内「偏好设置」中添加，或传入 --add-to-steam）。"
    fi
fi

INSTALL_ARGS=()
if [[ "$ADD_TO_STEAM" == "1" ]]; then
    INSTALL_ARGS+=(--add-to-steam)
    if [[ "$RESTART_STEAM" -eq 1 ]]; then
        INSTALL_ARGS+=(--restart-steam)
    fi
fi

bash "${BUNDLE_DIR}/install.sh" "${INSTALL_ARGS[@]}"

echo
echo "🎉 Sharlayan v${VERSION} 安装完成！"
if ! echo ":${PATH}:" | grep -q ":${HOME}/.local/bin:"; then
    echo "提示: ~/.local/bin 尚未在当前 PATH 中，可直接从桌面应用菜单启动，或运行 ~/.local/opt/sharlayan/sharlayan"
fi
echo "如需卸载: sharlayan uninstall（或 ~/.local/opt/sharlayan/uninstall.sh）"
