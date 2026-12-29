"""Build a UTF-8 notice file using Python 3.9+ and the local Cargo cache.

    python scripts/notices.py THIRD_PARTY.txt [--mingw <mingw64 prefix>]

Use --target once per packaged target to override the default three targets.
Populate the cache first with cargo fetch --locked --target <target>.
"""

import argparse
import json
import re
import subprocess
from collections import defaultdict
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
TAPVEO = ROOT / "vendor" / "tapveo"
TARGETS = ("x86_64-pc-windows-gnu", "aarch64-apple-darwin", "x86_64-apple-darwin")
NOTICE = re.compile(
    r"^(?:unlicen[cs]e|licen[cs]es?|notices?|copying\d*|copyright|patents?|"
    r"authors|ofl|ufl)(?:$|[-_.])|[-_]licen[cs]e(?:\.txt)?$",
    re.I,
)


def dependencies(targets):
    """Merge resolved dependencies by package ID without emitting that ID."""
    packages = {}
    platforms = defaultdict(set)
    for target in targets:
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--format-version=1", "--offline", "--locked",
             "--filter-platform", target],
            cwd=ROOT,
        ))
        for package in metadata["packages"]:
            key = package["id"]
            if key != metadata["resolve"]["root"]:
                packages[key] = package
                platforms[key].add(target)
    for package in sorted(packages.values(), key=lambda p: (p["name"], p["version"])):
        yield package, sorted(platforms[package["id"]])


def notices(package):
    root = Path(package["manifest_path"]).parent
    if root.is_relative_to(TAPVEO):
        return TAPVEO, [TAPVEO / "LICENSE", TAPVEO / "NOTICE.md"]

    files = set()
    for path in root.rglob("*"):
        if not path.is_file() or path.suffix.lower() in (".rs", ".c", ".cpp", ".h"):
            continue
        relative = path.relative_to(root)
        if relative.parts[0] in ("tests", "benches", "examples"):
            continue
        # egui's default fonts ship their own notices alongside the font files.
        if NOTICE.search(path.name) or relative.as_posix() == "fonts/Hack-Regular.txt":
            files.add(path)
    if package.get("license_file"):
        files.add(root / package["license_file"])
    if package["name"] == "turbojpeg-sys":
        files.add(root / "libjpeg-turbo" / "README.ijg")
    if package["name"] == "shairplay":
        files.add(root / "docs" / "fairplay-provenance.md")
    return root, sorted(files)


def generate(targets, mingw):
    lines = [
        "LumaPort | Third-party notices",
        "Targets  " + ", ".join(sorted(targets)),
        "",
        "The inventory includes Cargo build dependencies and platform-specific crates.",
        "License expressions are those declared by the packages. Text references point",
        "to the accompanying files below. Identical texts are printed once.",
        "Where a package omits license files, see its declaration and source links.",
        "",
        "LumaPort | MIT",
        "https://github.com/mxl123/luma-port",
    ]
    texts = {}

    def attach(base, paths):
        for path in paths:
            text = path.read_text(encoding="utf-8-sig").rstrip()
            if not text or "\0" in text:
                raise ValueError(f"Invalid notice file {path.name}")
            ref = texts.setdefault(text, len(texts) + 1)
            lines.append(f"  [{ref:03}] {path.relative_to(base).as_posix()}")

    attach(ROOT, [ROOT / "LICENSE"])
    lines.extend(["", "This software is based in part on the work of the Independent JPEG Group.",
                  "", "LumaPort UI | Noto Sans SC subset, OFL-1.1",
                  "https://github.com/google/fonts/tree/d50d12f162efc7bde4ce60f64b03949c56c9f317/ofl/notosanssc"])
    attach(ROOT, [ROOT / "licenses" / "OFL-NotoSansSC.txt"])
    lines.extend(["", "LumaPort Mono | Azeret Mono subset, OFL-1.1",
                  "https://github.com/google/fonts/tree/d50d12f162efc7bde4ce60f64b03949c56c9f317/ofl/azeretmono"])
    attach(ROOT, [ROOT / "licenses" / "OFL-AzeretMono.txt"])
    lines.extend(["", "Tapveo Core | Host libraries"])
    attach(ROOT, [TAPVEO / "LICENSE", TAPVEO / "NOTICE.md"])
    lines.extend(["", "Tapveo Core | XIAO ESP32-S3 firmware",
                  "https://github.com/tapveo/core/releases/tag/v0.4.1"])
    attach(ROOT, [ROOT / "firmware" / "LICENSE.tapveo-v0.4.1"])
    if mingw:
        base = mingw / "share" / "licenses"
        lines.extend(["", "MinGW-w64 | Windows runtime and GCC runtime libraries"])
        for name in ("crt", "libgcc", "libstdc++", "libwinpthread"):
            files = sorted((base / name).glob("COPYING*"))
            if not files:
                raise FileNotFoundError(f"No MinGW license files for {name}")
            attach(base, files)

    for package, platforms in dependencies(targets):
        name, version = package["name"], package["version"]
        lines.extend([
            "",
            f"{name} {version}  |  {package['license'] or 'see license file'}",
            "  " + ", ".join(platforms),
        ])
        if package["source"]:
            lines.append(f"  https://crates.io/crates/{name}/{version}")
        repo = package["repository"]
        if repo and repo.startswith(("http://", "https://")):
            lines.append("  " + repo)
        if package["authors"]:
            lines.append("  " + ", ".join(package["authors"]))
        root, paths = notices(package)
        if paths:
            attach(root, paths)
            if name == "shairplay":
                attach(ROOT, [ROOT / "licenses" / "GPL-3.0.txt"])
        else:
            lines.append("  No separate license text included in this crate.")

    lines.extend(["", "License and notice texts"])
    for text, ref in texts.items():
        lines.extend(["", f"[{ref:03}] " + "=" * 64, text])
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--target", action="append", help="Rust target triple (repeatable)")
    parser.add_argument("--mingw", type=Path, help="MinGW prefix containing share/licenses")
    args = parser.parse_args()
    data = generate(args.target or TARGETS, args.mingw)
    args.output.write_bytes(data.encode("utf-8"))


if __name__ == "__main__":
    main()
