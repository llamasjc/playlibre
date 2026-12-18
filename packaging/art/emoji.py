#!/usr/bin/env python3
"""Builds the emoji from Twemoji (https://github.com/jdecked/twemoji):

    python3 packaging/art/emoji.py path/to/twemoji

writes crates/playlibre/assets/emoji/emoji.ttf and emoji.bin. Needs fontTools.
"""

import struct
import sys
from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.feaLib.builder import addOpenTypeFeaturesFromString

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "crates/playlibre/assets/emoji"

TEXT = {
    0xA9, 0xAE, 0x203C, 0x2049, 0x2122, 0x2139, 0x2934, 0x2935, 0x2B05, 0x2B06, 0x2B07,
    0x25AA, 0x25AB, 0x25B6, 0x25C0, 0x25FB, 0x25FC, 0x2714, 0x2716,
    0x2660, 0x2663, 0x2665, 0x2666, 0x2640, 0x2642, 0x23CF, 0x23ED, 0x23EE, 0x23EF,
    0x23F1, 0x23F2, 0x23F8, 0x23F9, 0x23FA, 0x3030, 0x303D,
    *range(0x2194, 0x21AB), *range(0x30, 0x3A), 0x23, 0x2A,
}
JOINERS = [0x200D, 0xFE0F, 0x20E3, *range(0xE0020, 0xE0080)]


def name(seq):
    return "_".join(f"u{c:04X}" for c in seq)


def main():
    pngs = sorted((Path(sys.argv[1]) / "assets/72x72").glob("*.png"))
    seqs = {}
    for png in pngs:
        seq = tuple(int(c, 16) for c in png.stem.split("-"))
        if len(seq) == 1 and seq[0] in TEXT:
            continue
        seqs[seq] = png

    singles = {s[0] for s in seqs if len(s) == 1} | {c for s in seqs for c in s if c not in TEXT}
    singles -= set(JOINERS)
    ligatures = {}
    for seq in seqs:
        if len(seq) > 1 and seq[0] not in TEXT:
            ligatures[seq] = name(seq)
            bare = tuple(c for c in seq if c != 0xFE0F)
            if len(bare) > 1:
                ligatures.setdefault(bare, name(seq))

    zero = {name((c,)) for c in JOINERS}
    glyphs = [".notdef"] + [name((c,)) for c in sorted(singles | set(JOINERS))]
    glyphs += sorted({g for g in ligatures.values()} - set(glyphs))
    cmap = {c: name((c,)) for c in singles | set(JOINERS)}

    fb = FontBuilder(1000, isTTF=True)
    fb.setupGlyphOrder(glyphs)
    fb.setupCharacterMap(cmap)
    empty = TTGlyphPen(None).glyph()
    fb.setupGlyf({g: empty for g in glyphs})
    fb.setupHorizontalMetrics({g: (0 if g in zero else 1200, 0) for g in glyphs})
    fb.setupHorizontalHeader(ascent=950, descent=-250)
    fb.setupNameTable({"familyName": "PlayLibre Emoji", "styleName": "Regular"})
    fb.setupOS2(sTypoAscender=950, sTypoDescender=-250, usWinAscent=950, usWinDescent=250)
    fb.setupPost()
    rules = "\n".join(
        f"  sub {' '.join(name((c,)) for c in seq)} by {glyph};"
        for seq, glyph in sorted(ligatures.items(), key=lambda kv: -len(kv[0]))
        if all(c in cmap for c in seq)
    )
    addOpenTypeFeaturesFromString(fb.font, f"feature ccmp {{\n{rules}\n}} ccmp;\n")
    OUT.mkdir(parents=True, exist_ok=True)
    fb.save(OUT / "emoji.ttf")

    with open(OUT / "emoji.bin", "wb") as out:
        for seq, png in sorted(seqs.items()):
            key = "".join(chr(c) for c in seq if c != 0xFE0F).encode()
            data = png.read_bytes()
            out.write(struct.pack("<B", len(key)) + key + struct.pack("<I", len(data)) + data)


main()
