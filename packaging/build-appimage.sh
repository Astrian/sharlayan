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

install -m 0644 crates/sharlayan-app/assets/sharlayan.desktop "${APPDIR}/sharlayan.desktop"
install -m 0644 crates/sharlayan-app/assets/sharlayan.desktop "${APPDIR}/usr/share/applications/sharlayan.desktop"
install -m 0644 crates/sharlayan-app/assets/icons/sharlayan.svg "${APPDIR}/sharlayan.svg"
install -m 0644 crates/sharlayan-app/assets/icons/sharlayan.svg "${APPDIR}/usr/share/icons/hicolor/scalable/apps/sharlayan.svg"
install -m 0644 crates/sharlayan-app/assets/steam-grid/icon.png "${APPDIR}/sharlayan.png"
install -m 0644 crates/sharlayan-app/assets/steam-grid/icon.png "${APPDIR}/usr/share/icons/hicolor/512x512/apps/sharlayan.png"
ln -sfn sharlayan.png "${APPDIR}/.DirIcon"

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
