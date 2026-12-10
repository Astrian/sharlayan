#!/usr/bin/env bash
# Builds a self-contained portable x86_64 AppImage for Sharlayan (`Sharlayan-<tag>-x86_64.AppImage`),
# bundling `sharlayan`, `lan-auth-dist/`, desktop entry, and icons.

set -euo pipefail

BIN_PATH="${1:?Usage: build-appimage.sh <sharlayan-bin> <lan-auth-dist-dir> <output-appimage-path>}"
WEB_DIST_DIR="${2:?missing lan-auth-dist-dir}"
OUT_APPIMAGE="${3:?missing output-appimage-path}"

WORK_DIR="$(mktemp -d /tmp/sharlayan-appdir.XXXXXX)"
trap 'rm -rf "$WORK_DIR"' EXIT

APPDIR="${WORK_DIR}/Sharlayan.AppDir"
mkdir -p \
    "${APPDIR}/usr/bin" \
    "${APPDIR}/usr/share/sharlayan" \
    "${APPDIR}/usr/share/applications" \
    "${APPDIR}/usr/share/icons/hicolor/scalable/apps" \
    "${APPDIR}/usr/share/icons/hicolor/512x512/apps"

install -m 0755 "$BIN_PATH" "${APPDIR}/usr/bin/sharlayan"
cp -r "$WEB_DIST_DIR" "${APPDIR}/usr/share/sharlayan/lan-auth-dist"
chmod -R u=rwX,go=rX "${APPDIR}/usr/share/sharlayan/lan-auth-dist"

# Bundle static TrueType Noto Sans SC (Regular usWeightClass=400 + Bold usWeightClass=700)
# so AppImage releases render both Latin and CJK cleanly across SteamOS / Bazzite / Fedora
# without hitting `swash 0.1` CFF2 variable-font tofu (`NotoSansCJK-VF.ttc`).
NOTO_SANS_SC_SRC=""
for candidate in \
    "${SHARLAYAN_NOTO_SANS_SC_DIR:-}" \
    "$(dirname "$BIN_PATH")/fonts/NotoSansSC" \
    "target/release/fonts/NotoSansSC"; do
    if [[ -n "$candidate" && -f "${candidate}/NotoSansSC-Regular.ttf" ]]; then
        NOTO_SANS_SC_SRC="$candidate"
        break
    fi
done
mkdir -p "${APPDIR}/usr/share/fonts/NotoSansSC"
if [[ -n "$NOTO_SANS_SC_SRC" ]]; then
    install -m 0644 "${NOTO_SANS_SC_SRC}/NotoSansSC-Regular.ttf" "${APPDIR}/usr/share/fonts/NotoSansSC/NotoSansSC-Regular.ttf"
    if [[ -f "${NOTO_SANS_SC_SRC}/NotoSansSC-Bold.ttf" ]]; then
        install -m 0644 "${NOTO_SANS_SC_SRC}/NotoSansSC-Bold.ttf" "${APPDIR}/usr/share/fonts/NotoSansSC/NotoSansSC-Bold.ttf"
    fi
    echo "✓ Bundled static TrueType Noto Sans SC from: $NOTO_SANS_SC_SRC"
else
    echo "↓ Downloading static TrueType Noto Sans SC (SIL OFL 1.1)..."
    curl -fsSL -o "${APPDIR}/usr/share/fonts/NotoSansSC/NotoSansSC-Regular.ttf" \
        "https://fonts.gstatic.com/s/notosanssc/v41/k3kCo84MPvpLmixcA63oeAL7Iqp5IZJF9bmaG9_FnYw.ttf"
    curl -fsSL -o "${APPDIR}/usr/share/fonts/NotoSansSC/NotoSansSC-Bold.ttf" \
        "https://fonts.gstatic.com/s/notosanssc/v41/k3kCo84MPvpLmixcA63oeAL7Iqp5IZJF9bmaGzjCnYw.ttf"
    echo "✓ Bundled static TrueType Noto Sans SC (Regular + Bold)"
fi

install -m 0644 crates/sharlayan-app/assets/sharlayan.desktop "${APPDIR}/sharlayan.desktop"
install -m 0644 crates/sharlayan-app/assets/sharlayan.desktop "${APPDIR}/usr/share/applications/sharlayan.desktop"
install -m 0644 crates/sharlayan-app/assets/icons/sharlayan.svg "${APPDIR}/sharlayan.svg"
install -m 0644 crates/sharlayan-app/assets/icons/sharlayan.svg "${APPDIR}/usr/share/icons/hicolor/scalable/apps/sharlayan.svg"
install -m 0644 crates/sharlayan-app/assets/steam-grid/icon.png "${APPDIR}/sharlayan.png"
install -m 0644 crates/sharlayan-app/assets/steam-grid/icon.png "${APPDIR}/usr/share/icons/hicolor/512x512/apps/sharlayan.png"
ln -sfn sharlayan.png "${APPDIR}/.DirIcon"

mkdir -p "${APPDIR}/usr/share/doc/sharlayan"
install -m 0644 UNLICENSE "${APPDIR}/usr/share/doc/sharlayan/UNLICENSE"
if [[ -f THIRD_PARTY_NOTICES.md ]]; then
    install -m 0644 THIRD_PARTY_NOTICES.md "${APPDIR}/usr/share/doc/sharlayan/THIRD_PARTY_NOTICES.md"
fi

cat > "${APPDIR}/AppRun" <<'EOF'
#!/usr/bin/env bash
APPDIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [[ -d "${APPDIR}/usr/share/sharlayan/lan-auth-dist" ]]; then
    if [[ -z "${SHARLAYAN_LAN_WEB_DIST:-}" || ! -d "${SHARLAYAN_LAN_WEB_DIST}" || "${SHARLAYAN_LAN_WEB_DIST}" == /tmp/.mount_* ]]; then
        export SHARLAYAN_LAN_WEB_DIST="${APPDIR}/usr/share/sharlayan/lan-auth-dist"
    fi
fi
exec "${APPDIR}/usr/bin/sharlayan" "$@"
EOF
chmod 0755 "${APPDIR}/AppRun"

APPIMAGETOOL_VERSION="1.9.1"
APPIMAGETOOL_SHA256="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"

APPIMAGETOOL="${APPIMAGETOOL_BIN:-}"
if [[ -z "$APPIMAGETOOL" ]]; then
    if command -v appimagetool >/dev/null 2>&1; then
        APPIMAGETOOL="$(command -v appimagetool)"
    else
        APPIMAGETOOL="${WORK_DIR}/appimagetool-x86_64.AppImage"
        curl -fsSL -o "$APPIMAGETOOL" \
            "https://github.com/AppImage/appimagetool/releases/download/${APPIMAGETOOL_VERSION}/appimagetool-x86_64.AppImage"
        echo "${APPIMAGETOOL_SHA256}  ${APPIMAGETOOL}" | sha256sum -c -
        chmod 0755 "$APPIMAGETOOL"
    fi
fi

mkdir -p "$(dirname "$OUT_APPIMAGE")"
ARCH=x86_64 "$APPIMAGETOOL" --appimage-extract-and-run "$APPDIR" "$OUT_APPIMAGE"
chmod 0755 "$OUT_APPIMAGE"
echo "✓ Built AppImage: $OUT_APPIMAGE"
