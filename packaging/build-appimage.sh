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

# Bundle static TrueType `Sharlayan UI Sans` (Allo ROND=30 opsz=14 Latin + Noto Sans SC CJK,
# usWeightClass=400/700, glyf + GPOS kern) so AppImage releases render both Latin and CJK cleanly
# across SteamOS / Bazzite / Fedora without hitting `swash 0.1` CFF2 variable-font tofu.
UI_FONT_SRC=""
for candidate in \
    "${SHARLAYAN_UI_FONT_DIR:-}" \
    "$(dirname "$BIN_PATH")/fonts/SharlayanUISans" \
    "target/release/fonts/SharlayanUISans"; do
    if [[ -n "$candidate" && -f "${candidate}/SharlayanUISans-Regular.ttf" && -f "${candidate}/SharlayanUISans-Bold.ttf" ]]; then
        UI_FONT_SRC="$candidate"
        break
    fi
done

if [[ -n "$UI_FONT_SRC" ]]; then
    mkdir -p "${APPDIR}/usr/share/fonts/SharlayanUISans"
    install -m 0644 "${UI_FONT_SRC}/SharlayanUISans-Regular.ttf" "${APPDIR}/usr/share/fonts/SharlayanUISans/SharlayanUISans-Regular.ttf"
    install -m 0644 "${UI_FONT_SRC}/SharlayanUISans-Bold.ttf" "${APPDIR}/usr/share/fonts/SharlayanUISans/SharlayanUISans-Bold.ttf"
    echo "✓ Bundled static TrueType Sharlayan UI Sans from: $UI_FONT_SRC"
else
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
    NOTO_STAGE="${WORK_DIR}/NotoSansSC"
    mkdir -p "$NOTO_STAGE"
    if [[ -n "$NOTO_SANS_SC_SRC" ]]; then
        install -m 0644 "${NOTO_SANS_SC_SRC}/NotoSansSC-Regular.ttf" "${NOTO_STAGE}/NotoSansSC-Regular.ttf"
        if [[ -f "${NOTO_SANS_SC_SRC}/NotoSansSC-Bold.ttf" ]]; then
            install -m 0644 "${NOTO_SANS_SC_SRC}/NotoSansSC-Bold.ttf" "${NOTO_STAGE}/NotoSansSC-Bold.ttf"
        fi
    else
        echo "↓ Downloading static TrueType Noto Sans SC (SIL OFL 1.1)..."
        curl -fsSL -o "${NOTO_STAGE}/NotoSansSC-Regular.ttf" \
            "https://fonts.gstatic.com/s/notosanssc/v41/k3kCo84MPvpLmixcA63oeAL7Iqp5IZJF9bmaG9_FnYw.ttf"
        curl -fsSL -o "${NOTO_STAGE}/NotoSansSC-Bold.ttf" \
            "https://fonts.gstatic.com/s/notosanssc/v41/k3kCo84MPvpLmixcA63oeAL7Iqp5IZJF9bmaGzjCnYw.ttf"
    fi

    ALLO_VF="${WORK_DIR}/AlloVariable.ttf"
    if [[ -f "packaging/build-ui-font.py" ]] && (command -v uv >/dev/null 2>&1 || python3 -c "import fontTools" >/dev/null 2>&1); then
        echo "↓ Downloading AlloVariable.ttf (SIL OFL 1.1) and synthesizing Sharlayan UI Sans..."
        curl -fsSL -o "$ALLO_VF" \
            "https://raw.githubusercontent.com/joshpuckett/allo/main/fonts/variable/AlloVariable.ttf"
        mkdir -p "${APPDIR}/usr/share/fonts/SharlayanUISans"
        if command -v uv >/dev/null 2>&1; then
            uv run --with fonttools packaging/build-ui-font.py \
                --allo "$ALLO_VF" \
                --noto-dir "$NOTO_STAGE" \
                --out-dir "${APPDIR}/usr/share/fonts/SharlayanUISans"
        else
            python3 packaging/build-ui-font.py \
                --allo "$ALLO_VF" \
                --noto-dir "$NOTO_STAGE" \
                --out-dir "${APPDIR}/usr/share/fonts/SharlayanUISans"
        fi
        echo "✓ Synthesized and bundled Sharlayan UI Sans (Regular + Bold)"
    else
        mkdir -p "${APPDIR}/usr/share/fonts/NotoSansSC"
        install -m 0644 "${NOTO_STAGE}/NotoSansSC-Regular.ttf" "${APPDIR}/usr/share/fonts/NotoSansSC/NotoSansSC-Regular.ttf"
        if [[ -f "${NOTO_STAGE}/NotoSansSC-Bold.ttf" ]]; then
            install -m 0644 "${NOTO_STAGE}/NotoSansSC-Bold.ttf" "${APPDIR}/usr/share/fonts/NotoSansSC/NotoSansSC-Bold.ttf"
        fi
        echo "✓ Bundled fallback static TrueType Noto Sans SC (Regular + Bold)"
    fi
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
