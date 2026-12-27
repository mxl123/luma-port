"""Regenerate the offline UI fallback, optional for ordinary builds.

    python -m pip install fonttools==4.60.1
    python scripts/subset_font.py /path/to/NotoSansSC.ttf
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


def generate(source):
    if sha256(source.read_bytes()).hexdigest() != DIGEST:
        raise ValueError(f"Expected pinned Noto Sans SC from {UPSTREAM}")
    text = "".join(p.read_text(encoding="utf-8") for tree in ["src", "vendor/tapveo/crates"]
                   for p in (ROOT / tree).rglob("*.rs"))
    chars = set(range(32, 127)) | {ord(c) for c in text if ord(c) >= 128}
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
    for weight, style in [(400, "Regular"), (600, "Semibold")]:
        font = instantiateVariableFont(base, {"wght": weight})
        font.recalcTimestamp = False
        names = {1: "LumaPort UI", 2: style, 3: f"LumaPortUI-{style}-1.0",
                 4: f"LumaPort UI {style}", 6: f"LumaPortUI-{style}",
                 16: "LumaPort UI", 17: style}
        for record in font["name"].names:
            if record.nameID in names:
                record.string = names[record.nameID].encode(record.getEncoding())
        result = ROOT / "assets" / f"LumaPortUI-{style}.ttf"
        font.save(result)
        print(result.name, len(font.getBestCmap()), "code points")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("font", type=Path, help=UPSTREAM)
    generate(parser.parse_args().font)
