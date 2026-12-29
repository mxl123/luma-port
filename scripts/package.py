"""Pack already built, locked release targets. Python 3.9+, standard library only."""
import argparse
import os
import plistlib
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
import zipfile

ROOT = Path(__file__).resolve().parents[1]
VERSION = re.search(r'^version = "([^"]+)"', (ROOT / "Cargo.toml").read_text("utf-8"), re.M)[1]


# Rust target architecture -> Mach-O CPU type and download label.
MAC_ARCHES = {
    "x86_64": (0x1000007, "Intel-x86_64"),
    "aarch64": (0x100000c, "Apple-Silicon-arm64"),
}


def release_binary(path):
    blob = path.read_bytes()
    if b"LUMAPORT_LAYOUT_TEST" in blob or b"LUMAPORT_TEST_REPLAY" in blob:
        raise ValueError(f"Test fixtures in {path}. Rebuild with cargo build --release --locked")
    return blob


def windows_imports(blob, pe):
    """Read direct PE32+ loader imports without executing a cross-built app."""
    invalid = ValueError("Invalid Windows import table")
    optional = pe + 24
    count = struct.unpack_from("<H", blob, pe+6)[0]
    length = struct.unpack_from("<H", blob, pe+20)[0]
    sections = optional + length
    if not 1 <= count <= 96 or length < 128 or sections + 40*count > len(blob):
        raise invalid
    if struct.unpack_from("<I", blob, optional+108)[0] < 2:
        raise invalid
    start, size = struct.unpack_from("<II", blob, optional+120)
    ranges = [struct.unpack_from("<III", blob, sections + i*40 + 12) for i in range(count)]

    def locate(rva):
        for address, raw_size, raw in ranges:
            if address <= rva < address + raw_size and raw + raw_size <= len(blob):
                return raw + rva - address, raw + raw_size
        raise invalid

    first, end = locate(start)
    if size < 40 or first + size > end:
        raise invalid
    names = set()
    for pos in range(first, first+size-19, 20):
        descriptor = struct.unpack_from("<5I", blob, pos)
        if not any(descriptor):
            if not names:
                raise invalid
            return names
        name, stop = locate(descriptor[3])
        nul = blob.find(b"\0", name, min(name+260, stop))
        if nul <= name or not blob[name:nul].isascii():
            raise invalid
        names.add(blob[name:nul].decode("ascii").lower())
    raise invalid


def windows_executable(path):
    blob = release_binary(path)
    # A PE32+ AMD64 GUI application. Reject a test console or the wrong target.
    if blob[:2] != b"MZ" or len(blob) < 64:
        raise ValueError(f"Missing Windows executable header in {path}")
    pe = struct.unpack_from("<I", blob, 0x3c)[0]
    if (pe + 94 > len(blob) or blob[pe:pe+4] != b"PE\0\0"
            or struct.unpack_from("<H", blob, pe+4)[0] != 0x8664
            or struct.unpack_from("<H", blob, pe+24)[0] != 0x20b
            or struct.unpack_from("<H", blob, pe+92)[0] != 2):
        raise ValueError(f"Expected a Windows x64 GUI executable in {path}")
    # Build hosts may already have a compiler runtime installed. A successful
    # smoke test there does not prove that the ZIP can start on a clean PC.
    extra = sorted(dll for dll in windows_imports(blob, pe)
                   if re.match(r"(vcruntime|msvcp|concrt|vcomp)[0-9]", dll)
                   or dll.startswith(("libwinpthread", "libstdc++", "libgcc_s", "msys-")))
    if extra:
        raise ValueError("Unbundled compiler runtime: " + ", ".join(extra) +
                         ". Use the static release instructions in docs/build.md.")
    return blob


def mac_executable(inputs):
    """Validate the thin executables. Only combine them for a universal build."""
    # FAT_MAGIC, 32-bit offsets and 16 KiB alignment, just as for lipo -create.
    out = bytearray(8 + len(inputs) * 20)
    struct.pack_into(">II", out, 0, 0xcafebabe, len(inputs))
    for i, (arch, path) in enumerate(inputs.items()):
        blob = release_binary(path)
        if len(blob) < 32:
            raise ValueError(f"Missing Mach-O header in {path}")
        magic, cpu, subtype, filetype = struct.unpack_from("<4I", blob)
        if (magic, cpu, filetype) != (0xfeedfacf, MAC_ARCHES[arch][0], 2):
            raise ValueError(f"Unexpected architecture or file type in {path}")
        if len(inputs) == 1:
            return blob
        out.extend(bytes((-len(out)) % 16384))
        struct.pack_into(">5I", out, 8 + 20 * i, cpu, subtype, len(out), len(blob), 14)
        out.extend(blob)
    return out


def mac_bundle(target, root, signer, arch):
    arches = [arch] if arch else MAC_ARCHES
    binaries = {a: target / f"{a}-apple-darwin" / "release/lumaport" for a in arches}
    app = root / "LumaPort.app"
    contents = app / "Contents"
    main = contents / "MacOS/LumaPort"
    main.parent.mkdir(parents=True)
    main.write_bytes(mac_executable(binaries))
    main.chmod(0o755)
    resources = contents / "Resources"
    resources.mkdir()
    shutil.copyfile(ROOT / "assets/brand/LumaPort.icns", resources / "LumaPort.icns")
    # macOS displays this prompt outside the app in the user's system language.
    network_usage = {
        "en": "LumaPort uses the local network for iPhone screen mirroring and ESP32 board connections.",
        "zh-Hans": "在局域网发现并接收 iPhone 屏幕镜像，连接 ESP32 控制板。",
    }
    for language, message in network_usage.items():
        folder = resources / f"{language}.lproj"
        folder.mkdir()
        (folder / "InfoPlist.strings").write_text(
            f'"NSLocalNetworkUsageDescription" = "{message}";\n', encoding="utf-16")
    (contents / "Info.plist").write_bytes(plistlib.dumps({
        "CFBundleName": "LumaPort", "CFBundleExecutable": "LumaPort",
        "CFBundlePackageType": "APPL", "CFBundleIdentifier": "app.lumaport.desktop",
        "CFBundleIconFile": "LumaPort.icns", "CFBundleDevelopmentRegion": "en",
        "CFBundleLocalizations": list(network_usage),
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleVersion": VERSION, "CFBundleShortVersionString": VERSION,
        "LSMinimumSystemVersion": "12.0", "NSHighResolutionCapable": True,
        "NSLocalNetworkUsageDescription": network_usage["en"],
        "NSBonjourServices": ["_airplay._tcp", "_raop._tcp"],
    }))
    if signer:
        subprocess.run([signer, "sign", app], check=True)
    elif sys.platform == "darwin":
        subprocess.run(["codesign", "--force", "--sign", "-", app], check=True)
        subprocess.run(["codesign", "--verify", "--strict", app], check=True)
    else:
        raise RuntimeError("Cross packaging requires --rcodesign for ad hoc signing")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("platform", choices=("windows", "macos"))
    p.add_argument("--target", type=Path, default=Path(os.environ.get("CARGO_TARGET_DIR", ROOT/"target")))
    p.add_argument("--out", type=Path, default=ROOT/"dist")
    p.add_argument("--notices", type=Path, default=ROOT/"dist/THIRD_PARTY.txt")
    p.add_argument("--arch", choices=MAC_ARCHES, help="macOS target architecture (default: universal)")
    p.add_argument("--rcodesign")
    args = p.parse_args()
    if args.platform == "windows" and args.arch:
        p.error("--arch is only available for macOS")
    args.out.mkdir(exist_ok=True, parents=True)
    suffix = "Windows-x64"
    if args.platform == "macos":
        suffix = "macOS-" + (MAC_ARCHES[args.arch][1] if args.arch else "universal")
    dest = args.out / f"LumaPort-{VERSION}-{suffix}.zip"
    with TemporaryDirectory(prefix="lumaport-") as tmp:
        root = Path(tmp)
        if args.platform == "windows":
            (root / "LumaPort.exe").write_bytes(windows_executable(args.target / "release/lumaport.exe"))
        else:
            mac_bundle(args.target, root, args.rcodesign, args.arch)
        shutil.copyfile(args.notices, root / "THIRD_PARTY.txt")
        for doc in (
            "README.md", "README.zh-CN.md", "LICENSE", "THIRD_PARTY.md", "Cargo.toml", "Cargo.lock",
            "scripts/check_live.py", "scripts/notices.py", "scripts/fetch_firmware.py",
            "scripts/subset_font.py",
            "firmware/LICENSE.tapveo-v0.4.1", "vendor/tapveo/LICENSE", "vendor/tapveo/NOTICE.md",
        ):
            (root / doc).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / doc, root / doc)
        for directory in ("docs", "licenses"):
            shutil.copytree(ROOT / directory, root / directory, ignore=shutil.ignore_patterns(".*"))
        with zipfile.ZipFile(dest, "w", compresslevel=9) as z:
            for f in sorted(root.rglob("*")):
                if f.is_file():
                    info = zipfile.ZipInfo.from_file(f, f.relative_to(root).as_posix())
                    info.create_system = 3
                    info.external_attr = (0o100755 if f.name == "LumaPort" else 0o100644) << 16
                    z.writestr(info, f.read_bytes(), compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
    with zipfile.ZipFile(dest) as z:
        assert z.testzip() is None
    print(dest)


if __name__ == "__main__":
    main()
