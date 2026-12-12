#!/usr/bin/env python3
"""
Build static TrueType (`glyf`) `Sharlayan UI Sans` (Regular 400 + Bold 700) by combining:
  - Allo (`AlloVariable.ttf`, SIL OFL 1.1) instantiated at ROND=30, opsz=14, wght=400/700
    with `ss01` (single-story a), `ss03` (open 4/6/9), `ss05` (round dots), and `tnum`
    (tabular figures) baked into `cmap`, plus full `GPOS` `kern` table migrated.
  - Static TrueType `NotoSansSC-Regular.ttf` / `NotoSansSC-Bold.ttf` (SIL OFL 1.1, 1000 UPM).

Usage:
  uv run --with fonttools packaging/build-ui-font.py \
      --allo /path/to/AlloVariable.ttf \
      --noto-dir /path/to/NotoSansSC \
      --out-dir target/release/fonts/SharlayanUISans
"""

import argparse
import copy
from collections import defaultdict
from pathlib import Path

from fontTools.ttLib import TTFont
from fontTools.ttLib.scaleUpem import scale_upem
from fontTools.ttLib.tables import otTables
from fontTools.varLib.instancer import instantiateVariableFont


def should_take_from_allo(cp: int) -> bool:
    if 0x0020 <= cp <= 0x007E:
        return True
    if cp in (0x00A0, 0x00A9, 0x00AE, 0x00B0, 0x00B7, 0x00D7, 0x00F7):
        return True
    if 0x2013 <= cp <= 0x2026:  # dashes, quotes, bullet, ellipsis
        return True
    if 0x2190 <= cp <= 0x21FF:  # arrows
        return True
    return False


def bake_single_subst_features(font: TTFont, feature_tags: list[str]) -> dict[str, tuple[str, str]]:
    if "GSUB" not in font:
        return {}
    gsub = font["GSUB"].table
    lookup_indices: list[int] = []
    seen: set[int] = set()
    for tag in feature_tags:
        for fr in gsub.FeatureList.FeatureRecord:
            if fr.FeatureTag == tag:
                for idx in fr.Feature.LookupListIndex:
                    if idx not in seen:
                        seen.add(idx)
                        lookup_indices.append(idx)

    subst_map: dict[str, str] = {}
    for idx in lookup_indices:
        lookup = gsub.LookupList.Lookup[idx]
        if lookup.LookupType != 1:
            continue
        for subtable in lookup.SubTable:
            for src, dst in subtable.mapping.items():
                subst_map[src] = dst

    applied: dict[str, tuple[str, str]] = {}
    for table in font["cmap"].tables:
        if not table.isUnicode():
            continue
        for cp, gname in list(table.cmap.items()):
            cur = gname
            for _ in range(4):
                nxt = subst_map.get(cur)
                if not nxt or nxt == cur:
                    break
                cur = nxt
            if cur != gname:
                table.cmap[cp] = cur
                applied[chr(cp)] = (gname, cur)
    return applied


def copy_glyph_with_components(
    src_font: TTFont, dst_font: TTFont, src_gname: str, prefix: str, copied: dict[str, str]
) -> str:
    if src_gname in copied:
        return copied[src_gname]

    dst_gname = f"{prefix}{src_gname}"
    copied[src_gname] = dst_gname

    gcopy = copy.deepcopy(src_font["glyf"][src_gname])
    if gcopy.isComposite():
        for comp in gcopy.components:
            comp.glyphName = copy_glyph_with_components(src_font, dst_font, comp.glyphName, prefix, copied)

    dst_font["glyf"].glyphs[dst_gname] = gcopy
    dst_font["hmtx"].metrics[dst_gname] = src_font["hmtx"].metrics[src_gname]
    if "vmtx" in dst_font:
        dst_font["vmtx"].metrics[dst_gname] = (1000, 880)

    return dst_gname


def extract_allo_kern_pairs(allo_font: TTFont, copied: dict[str, str]) -> dict[tuple[str, str], int]:
    if "GPOS" not in allo_font:
        return {}
    gpos = allo_font["GPOS"].table
    kern_lookup_indices: list[int] = []
    seen: set[int] = set()
    for fr in gpos.FeatureList.FeatureRecord:
        if fr.FeatureTag == "kern":
            for idx in fr.Feature.LookupListIndex:
                if idx not in seen:
                    seen.add(idx)
                    kern_lookup_indices.append(idx)

    src_glyphs = set(copied.keys())
    total_kern: dict[tuple[str, str], int] = defaultdict(int)

    for idx in kern_lookup_indices:
        lookup = gpos.LookupList.Lookup[idx]
        if lookup.LookupType != 2:
            continue
        lookup_matched: dict[tuple[str, str], int] = {}
        for st in lookup.SubTable:
            if st.Format == 1:
                for g1, pair_set in zip(st.Coverage.glyphs, st.PairSet):
                    if g1 not in src_glyphs:
                        continue
                    for pvr in pair_set.PairValueRecord:
                        g2 = pvr.SecondGlyph
                        if g2 not in src_glyphs or (g1, g2) in lookup_matched:
                            continue
                        val = getattr(pvr.Value1, "XAdvance", 0) if pvr.Value1 else 0
                        lookup_matched[(g1, g2)] = val
            elif st.Format == 2:
                cov_set = set(st.Coverage.glyphs)
                c1_map = st.ClassDef1.classDefs
                c2_map = st.ClassDef2.classDefs
                for g1 in (g for g in src_glyphs if g in cov_set):
                    c1 = c1_map.get(g1, 0)
                    if c1 >= len(st.Class1Record):
                        continue
                    c1_rec = st.Class1Record[c1]
                    for g2 in src_glyphs:
                        if (g1, g2) in lookup_matched:
                            continue
                        c2 = c2_map.get(g2, 0)
                        if c2 >= len(c1_rec.Class2Record):
                            continue
                        c2_rec = c1_rec.Class2Record[c2]
                        val = getattr(c2_rec.Value1, "XAdvance", 0) if c2_rec.Value1 else 0
                        if val != 0:
                            lookup_matched[(g1, g2)] = val

        for (g1, g2), val in lookup_matched.items():
            if val != 0:
                total_kern[(copied[g1], copied[g2])] += val

    return {k: v for k, v in total_kern.items() if v != 0}


def build_cjk_punct_kern_pairs(noto_font: TTFont) -> dict[tuple[str, str], int]:
    """Build CLREQ-style CJK consecutive punctuation compression pairs in GPOS `kern` (1000 UPM)."""
    cmap = noto_font.getBestCmap()

    def glyphs(chars: str) -> list[str]:
        out = []
        for ch in chars:
            g = cmap.get(ord(ch))
            if g:
                out.append(g)
        return out

    cjk_open = glyphs("《【「『（〈［｛")
    cjk_close = glyphs("》】」』）〉］｝")
    cjk_pause = glyphs("，。、：；！？")
    space_g = cmap.get(0x0020)

    pairs: dict[tuple[str, str], int] = {}
    # Consecutive fullwidth punctuation pairs (each fullwidth mark carries ~480u dead whitespace)
    for g1 in cjk_close:
        for g2 in cjk_open:
            pairs[(g1, g2)] = -480
        for g2 in cjk_close:
            pairs[(g1, g2)] = -450
        for g2 in cjk_pause:
            pairs[(g1, g2)] = -480
        if space_g:
            # Gently tighten redundant ASCII space after fullwidth closing brackets (e.g. "《FF14》 12月3日")
            pairs[(g1, space_g)] = -180

    for g1 in cjk_open:
        for g2 in cjk_open:
            pairs[(g1, g2)] = -450

    for g1 in cjk_pause:
        for g2 in cjk_open:
            pairs[(g1, g2)] = -480
        for g2 in cjk_close:
            pairs[(g1, g2)] = -420

    # Tabular `7.` (`seven.tf` + `period.ss05`) loses Allo's native -124u proportional `7.` kern;
    # restore -120u optical tuck for version numbers / decimals (e.g. `7.05`, `7.59`) while keeping
    # digit-to-digit tabular columns strictly aligned.
    seven_g = cmap.get(ord("7"))
    period_g = cmap.get(ord("."))
    if seven_g and period_g:
        pairs[(seven_g, period_g)] = -120

    return pairs


def inject_gpos_kern(dst_font: TTFont, pairs: dict[tuple[str, str], int]) -> None:
    if not pairs or "GPOS" not in dst_font:
        return

    glyph_id = dst_font.getGlyphID
    by_g1: dict[str, list[tuple[str, int]]] = defaultdict(list)
    for (g1, g2), val in pairs.items():
        by_g1[g1].append((g2, val))

    sorted_g1s = sorted(by_g1.keys(), key=glyph_id)

    subtable = otTables.PairPos()
    subtable.Format = 1
    subtable.Coverage = otTables.Coverage()
    subtable.Coverage.glyphs = sorted_g1s
    subtable.ValueFormat1 = 4  # XAdvance
    subtable.ValueFormat2 = 0
    subtable.PairSet = []

    for g1 in sorted_g1s:
        ps = otTables.PairSet()
        ps.PairValueRecord = []
        for g2, val in sorted(by_g1[g1], key=lambda kv: glyph_id(kv[0])):
            pvr = otTables.PairValueRecord()
            pvr.SecondGlyph = g2
            v1 = otTables.ValueRecord()
            v1.XAdvance = val
            pvr.Value1 = v1
            ps.PairValueRecord.append(pvr)
        ps.PairValueCount = len(ps.PairValueRecord)
        subtable.PairSet.append(ps)
    subtable.PairSetCount = len(subtable.PairSet)

    lookup = otTables.Lookup()
    lookup.LookupType = 2
    lookup.LookupFlag = 0
    lookup.SubTable = [subtable]
    lookup.SubTableCount = 1

    gpos = dst_font["GPOS"].table
    new_lookup_idx = len(gpos.LookupList.Lookup)
    gpos.LookupList.Lookup.append(lookup)
    gpos.LookupList.LookupCount = len(gpos.LookupList.Lookup)

    for fr in gpos.FeatureList.FeatureRecord:
        if fr.FeatureTag == "kern":
            fr.Feature.LookupListIndex.append(new_lookup_idx)
            fr.Feature.LookupCount = len(fr.Feature.LookupListIndex)


def set_name_table(font: TTFont, family: str, subfamily: str, ps_name: str) -> None:
    name_table = font["name"]
    full_name = f"{family} {subfamily}" if subfamily != "Regular" else family
    unique_id = f"Sharlayan:{ps_name}:2026"
    updates = {
        1: family,
        2: subfamily,
        3: unique_id,
        4: full_name,
        6: ps_name,
        16: family,
        17: subfamily,
    }
    for nid, val in updates.items():
        name_table.setName(val, nid, 3, 1, 0x409)
        name_table.setName(val, nid, 1, 0, 0)


def build_weight(
    allo_vf_path: Path,
    noto_path: Path,
    out_path: Path,
    wght: int,
    subfamily: str,
    rond: float,
    opsz: float,
) -> None:
    allo_vf = TTFont(str(allo_vf_path))
    allo = instantiateVariableFont(
        allo_vf,
        {"wght": float(wght), "ROND": float(rond), "opsz": float(opsz)},
        inplace=False,
    )
    bake_single_subst_features(allo, ["ss01", "ss03", "ss05", "tnum"])
    scale_upem(allo, 1000)

    noto = TTFont(str(noto_path))
    allo_cmap = allo.getBestCmap()

    copied: dict[str, str] = {}
    replaced_count = 0

    for cp, src_gname in sorted(allo_cmap.items()):
        if not should_take_from_allo(cp):
            continue
        dst_gname = copy_glyph_with_components(allo, noto, src_gname, "allo.", copied)
        for table in noto["cmap"].tables:
            if table.isUnicode():
                if table.format == 4 and cp > 0xFFFF:
                    continue
                table.cmap[cp] = dst_gname
        replaced_count += 1

    glyph_order = list(noto.getGlyphOrder())
    existing_set = set(glyph_order)
    for g in copied.values():
        if g not in existing_set:
            glyph_order.append(g)
            existing_set.add(g)
    noto.setGlyphOrder(glyph_order)
    noto["maxp"].numGlyphs = len(glyph_order)

    kern_pairs = extract_allo_kern_pairs(allo, copied)
    cjk_punct_pairs = build_cjk_punct_kern_pairs(noto)
    kern_pairs.update(cjk_punct_pairs)
    inject_gpos_kern(noto, kern_pairs)

    noto["OS/2"].usWeightClass = wght
    set_name_table(noto, "Sharlayan UI Sans", subfamily, f"SharlayanUISans-{subfamily}")

    out_path.parent.mkdir(parents=True, exist_ok=True)
    noto.save(str(out_path))
    print(
        f"✓ Built {out_path.name} (wght={wght}, ROND={rond}, opsz={opsz}, "
        f"{replaced_count} codepoints, {len(kern_pairs)} GPOS kern pairs)"
    )


def main() -> None:
    parser = argparse.ArgumentParser(description="Build Sharlayan UI Sans static TrueType fonts.")
    parser.add_argument("--allo", required=True, type=Path, help="Path to AlloVariable.ttf")
    parser.add_argument("--noto-dir", required=True, type=Path, help="Directory with NotoSansSC-Regular/Bold.ttf")
    parser.add_argument("--out-dir", required=True, type=Path, help="Output directory")
    parser.add_argument("--rond", type=float, default=30.0, help="Allo ROND axis value (default: 30)")
    parser.add_argument("--opsz", type=float, default=14.0, help="Allo opsz axis value (default: 14)")
    args = parser.parse_args()

    build_weight(
        args.allo,
        args.noto_dir / "NotoSansSC-Regular.ttf",
        args.out_dir / "SharlayanUISans-Regular.ttf",
        400,
        "Regular",
        args.rond,
        args.opsz,
    )
    build_weight(
        args.allo,
        args.noto_dir / "NotoSansSC-Bold.ttf",
        args.out_dir / "SharlayanUISans-Bold.ttf",
        700,
        "Bold",
        args.rond,
        args.opsz,
    )


if __name__ == "__main__":
    main()
