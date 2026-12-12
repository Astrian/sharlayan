#!/usr/bin/env python3
"""
Regenerate the hand-maintained italic UI subset shipped with the app.

Rebuilds `crates/sharlayan-app/assets/fonts/SharlayanSans-Italic-Subset.ttf` from
static TrueType `NotoSansSC-Regular.ttf` (SIL OFL 1.1, 1000 UPM) as a 14-degree
true-sheared static `glyf` subset. The CJK outlines therefore match the
`Sharlayan UI Sans` family exactly, instead of the legacy `Droid Sans Fallback`
face that the previous subset was derived from.

`iced 0.13` (`cosmic-text 0.12`) does not synthesise `FAKE_ITALIC` skew for CJK
fallback faces, so the one italic tagline in the login view ships as this tiny
dedicated face (family `Sharlayan Sans`, style `Italic`).

Usage:
  uv run --with fonttools packaging/build-italic-subset.py \
      --noto target/release/fonts/NotoSansSC/NotoSansSC-Regular.ttf \
      --out crates/sharlayan-app/assets/fonts/SharlayanSans-Italic-Subset.ttf
"""

import argparse
import math
from pathlib import Path

from fontTools.pens.transformPen import TransformPen
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.subset import Options, Subsetter
from fontTools.ttLib import TTFont

# The only copy rendered with `FONT_SANS_ITALIC` (see `ui/views/login.rs`) plus the
# full-width punctuation that the login disclaimer may grow into, so a future
# tagline edit does not silently fall back to a tofu face.
TAGLINE = "怕就别开，开就别怕。"
GUARD_PUNCTUATION = "、。「」『』！？：；（）"

ITALIC_ANGLE_DEG = 14.0
FAMILY = "Sharlayan Sans"
SUBFAMILY = "Italic"
POSTSCRIPT_NAME = "SharlayanSans-Italic"


def set_name_table(font: TTFont) -> None:
    name_table = font["name"]
    updates = {
        1: FAMILY,
        2: SUBFAMILY,
        3: f"Sharlayan:{POSTSCRIPT_NAME}:2026",
        4: f"{FAMILY} {SUBFAMILY}",
        6: POSTSCRIPT_NAME,
        16: FAMILY,
        17: SUBFAMILY,
    }
    for nid, val in updates.items():
        name_table.setName(val, nid, 3, 1, 0x409)
        name_table.setName(val, nid, 1, 0, 0)


def subset_to_ui_chars(font: TTFont, chars: str) -> None:
    options = Options()
    options.notdef_outline = True
    options.recalc_bounds = True
    options.recalc_timestamp = False
    subsetter = Subsetter(options=options)
    subsetter.populate(unicodes=[ord(ch) for ch in chars])
    subsetter.subset(font)


def shear_glyphs(font: TTFont, angle_deg: float) -> None:
    """Apply a pure `x' = x + y·tan(angle)` shear around the baseline.

    Every glyph receives the same y-dependent offset, so relative sidebearings and
    inter-glyph spacing are preserved while the strokes lean right, matching the
    previous hand-sheared `Droid Sans Fallback` subset (verified against its point
    coordinates: `a = 1`, `b = tan(14°)`, `c = 0`).
    """
    shear = math.tan(math.radians(angle_deg))
    transform = (1.0, 0.0, shear, 1.0, 0.0, 0.0)
    glyph_set = font.getGlyphSet()
    sheared = {}
    for name in font.getGlyphOrder():
        pen = TTGlyphPen(glyph_set)
        glyph_set[name].draw(TransformPen(pen, transform))
        sheared[name] = pen.glyph()
    font["glyf"].glyphs.update(sheared)


def recalc_head_bounds(font: TTFont) -> None:
    glyf = font["glyf"]
    glyphs = [glyf[name] for name in font.getGlyphOrder()]
    for glyph in glyphs:
        glyph.recalcBounds(glyf)
    # `space` has no contours; keep the head box driven by real outlines only.
    drawn = [g for g in glyphs if g.numberOfContours != 0]
    font["head"].xMin = min((g.xMin for g in drawn), default=0)
    font["head"].yMin = min((g.yMin for g in drawn), default=0)
    font["head"].xMax = max((g.xMax for g in drawn), default=0)
    font["head"].yMax = max((g.yMax for g in drawn), default=0)


def mark_italic_style(font: TTFont) -> None:
    os2 = font["OS/2"]
    os2.usWeightClass = 400
    os2.fsSelection = (os2.fsSelection & ~0x40) | 0x01  # drop REGULAR, set ITALIC
    font["head"].macStyle = (
        font["head"].macStyle & ~0x01
    ) | 0x02  # drop BOLD, set ITALIC
    font["post"].italicAngle = -ITALIC_ANGLE_DEG


def build(noto_path: Path, out_path: Path) -> None:
    font = TTFont(str(noto_path))
    chars = TAGLINE + GUARD_PUNCTUATION + " "
    subset_to_ui_chars(font, chars)
    shear_glyphs(font, ITALIC_ANGLE_DEG)
    recalc_head_bounds(font)

    set_name_table(font)
    mark_italic_style(font)

    out_path.parent.mkdir(parents=True, exist_ok=True)
    font.save(str(out_path))
    print(
        f"✓ Built {out_path.name}: {len(font.getGlyphOrder())} glyphs, "
        f"{len(font.getBestCmap())} codepoints, {ITALIC_ANGLE_DEG:g}° shear "
        f"({out_path.stat().st_size} bytes)"
    )


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Build the sheared Sharlayan italic UI subset."
    )
    parser.add_argument(
        "--noto", required=True, type=Path, help="Path to NotoSansSC-Regular.ttf"
    )
    parser.add_argument("--out", required=True, type=Path, help="Output .ttf path")
    args = parser.parse_args()
    build(args.noto, args.out)


if __name__ == "__main__":
    main()
