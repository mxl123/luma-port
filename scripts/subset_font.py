"""Regenerate the offline desktop typefaces, optional for ordinary builds.

    python -m pip install fonttools==4.60.1
    python scripts/subset_font.py /path/to/NotoSansSC.ttf /path/to/AzeretMono.ttf
"""
import argparse
from hashlib import sha256
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

ROOT = Path(__file__).resolve().parents[1]
UPSTREAM = ("https://raw.githubusercontent.com/google/fonts/"
            "d50d12f162efc7bde4ce60f64b03949c56c9f317/ofl/notosanssc/NotoSansSC%5Bwght%5D.ttf")
DIGEST = "a3041811a78c361b1de50f953c805e0244951c21c5bd412f7232ef0d899af0da"


MONO = UPSTREAM.replace("notosanssc/NotoSansSC", "azeretmono/AzeretMono")
MONO_DIGEST = "f13962c26c1baa864aff7768364001f9bca6e506f41b9a3037c0d6a31e2ca736"


def generate(source, mono):
    if sha256(source.read_bytes()).hexdigest() != DIGEST:
        raise ValueError(f"Expected pinned Noto Sans SC from {UPSTREAM}")
    text = "".join(p.read_text(encoding="utf-8") for tree in ["src", "vendor/tapveo/crates"]
                   for p in (ROOT / tree).rglob("*.rs"))
    chars = set(range(32, 127)) | {ord(c) for c in text if ord(c) >= 128}
    if sha256(mono.read_bytes()).hexdigest() != MONO_DIGEST:
        raise ValueError(f"Expected pinned Azeret Mono from {MONO}")
    build(source, chars, "UI", [(400, "Regular"), (500, "Medium"), (700, "Bold")])
    build(mono, set(range(32, 127)), "Mono", [(400, "Regular")])


def build(source, chars, family, styles):
    base = TTFont(source, recalcTimestamp=False)
    missing = chars.difference(base.getBestCmap())
    if any(0x4E00 <= cp <= 0x9FFF for cp in missing):
        raise ValueError("Uncovered Chinese characters")
    options = subset.Options()
    options.hinting = False
    options.name_IDs = ["*"]
    options.layout_features = []
    font_subset = subset.Subsetter(options)
    font_subset.populate(unicodes=chars - missing)
    font_subset.subset(base)
    for weight, style in styles:
        font = instantiateVariableFont(base, {"wght": weight})
        font.recalcTimestamp = False
        names = {1: f"LumaPort {family}", 2: style, 3: f"LumaPort{family}-{style}-1.0",
                 4: f"LumaPort {family} {style}", 6: f"LumaPort{family}-{style}",
                 16: f"LumaPort {family}", 17: style}
        for record in font["name"].names:
            if record.nameID in names:
                record.string = names[record.nameID].encode(record.getEncoding())
        result = ROOT / "assets" / f"LumaPort{family}-{style}.ttf"
        font.save(result)
        print(result.name, len(font.getBestCmap()), "code points")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("font", type=Path, help=UPSTREAM)
    parser.add_argument("mono", type=Path, help=MONO)
    args = parser.parse_args()
    generate(args.font, args.mono)
