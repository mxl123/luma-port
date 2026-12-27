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
import zlib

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


def icon(release):
    # The build script renders the same 256-pixel RGBA icon for both platforms.
    data = max(release.glob("build/lumaport*/**/icon.rgba"), key=os.path.getmtime).read_bytes()
    assert len(data) == 256 * 1024

    def chunk(tag, payload):
        return (struct.pack(">I", len(payload)) + tag + payload +
                struct.pack(">I", zlib.crc32(tag + payload)))

    rows = b"".join(b"\0" + data[i:i+1024] for i in range(0, len(data), 1024))
    png = (b"\x89PNG\r\n\x1a\n" +
           chunk(b"IHDR", struct.pack(">2I5B", 256, 256, 8, 6, 0, 0, 0)) +
           chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b""))
    return struct.pack(">4sI4sI", b"icns", len(png)+16, b"ic08", len(png)+8) + png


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
    (resources / "LumaPort.icns").write_bytes(icon(binaries[arch or "aarch64"].parent))
    (contents / "Info.plist").write_bytes(plistlib.dumps({
        "CFBundleName": "LumaPort", "CFBundleExecutable": "LumaPort",
        "CFBundlePackageType": "APPL", "CFBundleIdentifier": "app.lumaport.desktop",
        "CFBundleIconFile": "LumaPort.icns", "CFBundleDevelopmentRegion": "zh_CN",
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleVersion": VERSION, "CFBundleShortVersionString": VERSION,
        "LSMinimumSystemVersion": "12.0", "NSHighResolutionCapable": True,
        "NSLocalNetworkUsageDescription": "在局域网发现并接收 iPhone 屏幕镜像，连接 ESP32 控制板。",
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
            "README.md", "README.en.md", "LICENSE", "THIRD_PARTY.md", "Cargo.toml", "Cargo.lock",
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
