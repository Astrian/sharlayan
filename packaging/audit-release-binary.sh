#!/usr/bin/env bash
# Automated Release Binary & Packaging Compatibility Gate for Sharlayan
# Verifies:
# 1. ELF DT_NEEDED shared library whitelist (zero accidental OpenSSL / GTK / libudev linkage)
# 2. Maximum GLIBC_* symbol version ceiling (default <= 2.35 for SteamOS 3.x / Bazzite / Ubuntu 22.04+)
# 3. FreeDesktop `.desktop` entry specification compliance
# 4. Headless CLI `--help` smoke execution

set -euo pipefail

BIN_PATH="${1:-target/release/sharlayan}"
MAX_GLIBC="2.35"
shift || true

while [[ $# -gt 0 ]]; do
    case "$1" in
        --max-glibc)
            MAX_GLIBC="$2"
            shift 2
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 1
            ;;
    esac
done

if [[ ! -x "$BIN_PATH" ]]; then
    echo "ERROR: release binary not found or not executable: $BIN_PATH" >&2
    exit 1
fi

echo "==> [1/4] Auditing ELF DT_NEEDED shared library whitelist on $BIN_PATH ..."
ALLOWED_LIBS="^(libc\.so\.6|libm\.so\.6|libgcc_s\.so\.1|ld-linux-x86-64\.so\.2|libpthread\.so\.0|libdl\.so\.2|librt\.so\.1)$"
NEEDED_LIBS="$(objdump -p "$BIN_PATH" | awk '/NEEDED/ { print $2 }')"
if [[ -z "$NEEDED_LIBS" ]]; then
    echo "  (statically linked: 0 NEEDED libraries)"
else
    while IFS= read -r lib; do
        [[ -z "$lib" ]] && continue
        echo "  NEEDED: $lib"
        if ! [[ "$lib" =~ $ALLOWED_LIBS ]]; then
            echo "ERROR: unexpected dynamic library dependency '$lib' breaks portable Linux handheld distribution!" >&2
            exit 1
        fi
    done <<< "$NEEDED_LIBS"
fi

echo "==> [2/4] Auditing GLIBC symbol version ceiling (<= GLIBC_${MAX_GLIBC}) ..."
HIGHEST_GLIBC="$(
    objdump -T "$BIN_PATH" \
        | grep -oE 'GLIBC_[0-9]+\.[0-9]+(\.[0-9]+)?' \
        | sed 's/^GLIBC_//' \
        | sort -uV \
        | tail -n 1 || true
)"
if [[ -n "$HIGHEST_GLIBC" ]]; then
    echo "  Highest required symbol: GLIBC_${HIGHEST_GLIBC} (ceiling: GLIBC_${MAX_GLIBC})"
    TOP_SORTED="$(printf '%s\n%s\n' "$MAX_GLIBC" "$HIGHEST_GLIBC" | sort -V | tail -n 1)"
    if [[ "$TOP_SORTED" != "$MAX_GLIBC" ]]; then
        echo "ERROR: binary requires GLIBC_${HIGHEST_GLIBC}, exceeding ceiling GLIBC_${MAX_GLIBC}!" >&2
        exit 1
    fi
fi

DESKTOP_FILE="crates/sharlayan-app/assets/sharlayan.desktop"
echo "==> [3/4] Validating FreeDesktop entry ($DESKTOP_FILE) ..."
if [[ ! -f "$DESKTOP_FILE" ]]; then
    echo "ERROR: desktop entry file not found: $DESKTOP_FILE" >&2
    exit 1
fi
if ! command -v desktop-file-validate >/dev/null 2>&1; then
    echo "ERROR: desktop-file-validate is required to audit FreeDesktop compliance (install desktop-file-utils)!" >&2
    exit 1
fi
desktop-file-validate "$DESKTOP_FILE"
echo "  desktop-file-validate: OK"

echo "==> [4/4] Running headless CLI smoke check ($BIN_PATH --help) ..."
HELP_OUT="$("$BIN_PATH" --help)"
if ! grep -q "Sharlayan" <<< "$HELP_OUT"; then
    echo "ERROR: unexpected --help output from $BIN_PATH" >&2
    exit 1
fi
echo "  CLI smoke check: OK"
echo "✓ All release binary & packaging compatibility checks passed!"
