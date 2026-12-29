"""Guard distribution archives against debug fixtures and wrong target binaries."""
import plistlib
import struct
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from package import MAC_ARCHES, mac_bundle, mac_executable, windows_executable


class ReleaseBinaryTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.path = Path(self.tmp.name) / "lumaport"

    @staticmethod
    def windows_fixture(import_name=b"KERNEL32.dll"):
        # PE32+ with one mapped .idata section, one DLL and a null descriptor.
        pe = 128
        exe = bytearray(1024)
        exe[:2] = b"MZ"
        struct.pack_into("<I", exe, 60, pe)
        struct.pack_into("<4sHH", exe, pe, b"PE\0\0", 0x8664, 1)
        struct.pack_into("<H", exe, pe+20, 240)
        struct.pack_into("<H", exe, pe+24, 0x20b)
        struct.pack_into("<H", exe, pe+92, 2)
        struct.pack_into("<I", exe, pe+24+108, 16)
        struct.pack_into("<II", exe, pe+24+120, 0x1000, 40)
        struct.pack_into("<8s4I", exe, pe+24+240, b".idata", 512, 0x1000, 512, 512)
        struct.pack_into("<I", exe, 512+12, 0x1080)
        exe[640:640+len(import_name)] = import_name
        return exe

    def test_windows_rejects_unbundled_compiler_runtimes(self):
        for name in [b"VCRUNTIME140.dll", b"vcruntime140_1.DLL", b"MSVCP140.dll",
                     b"libgcc_s_seh-1.dll", b"libwinpthread-1.dll", b"libstdc++-6.dll"]:
            with self.subTest(dll=name):
                self.path.write_bytes(self.windows_fixture(name))
                with self.assertRaisesRegex(ValueError, "runtime"):
                    windows_executable(self.path)
        # A message containing a DLL name is not a loader dependency.
        for name in [b"api-ms-win-crt-stdio-l1-1-0.dll", b"msvcp_win.dll"]:
            exe = self.windows_fixture(name)
            exe[700:716] = b"VCRUNTIME140.dll"
            self.path.write_bytes(exe)
            self.assertEqual(windows_executable(self.path), exe)

    def test_invalid_windows_imports(self):
        for offset, value in [(128+24+120, 1), (128+24+124, 20), (512+12, 0x8888),
                              (128+24+240+20, 2000), (128+24+108, 0)]:
            with self.subTest(offset=offset):
                exe = self.windows_fixture()
                struct.pack_into("<I", exe, offset, value)
                self.path.write_bytes(exe)
                with self.assertRaisesRegex(ValueError, "import"):
                    windows_executable(self.path)

    def test_windows_architecture_subsystem_and_offsets(self):
        pe = 128
        exe = self.windows_fixture()
        self.path.write_bytes(exe)
        self.assertEqual(windows_executable(self.path), exe)
        for offset, value in [(60, 500), (pe+4, 0xaa64), (pe+24, 0x10b), (pe+92, 3)]:
            with self.subTest(offset=offset):
                broken = bytearray(exe)
                struct.pack_into("<H", broken, offset, value)
                self.path.write_bytes(broken)
                with self.assertRaises(ValueError):
                    windows_executable(self.path)

    def test_truncated_headers(self):
        self.path.write_bytes(b"MZ")
        with self.assertRaises(ValueError):
            windows_executable(self.path)
        with self.assertRaises(ValueError):
            mac_executable({"aarch64": self.path})

    def test_mac_universal_slices_are_aligned_and_labelled_correctly(self):
        paths = {}
        for arch, (cpu, _) in MAC_ARCHES.items():
            path = Path(self.tmp.name) / arch
            path.write_bytes(struct.pack("<4I", 0xfeedfacf, cpu, 0, 2) + bytes(32))
            paths[arch] = path
        result = mac_executable(paths)
        self.assertEqual(struct.unpack_from(">II", result, 0), (0xcafebabe, 2))
        for i, (arch, path) in enumerate(paths.items()):
            cpu, _, start, size, power = struct.unpack_from(">5I", result, 8+20*i)
            self.assertEqual(cpu, MAC_ARCHES[arch][0])
            self.assertEqual(start % (1 << power), 0)
            self.assertEqual(result[start:start+size], path.read_bytes())
        with self.assertRaises(ValueError):
            mac_executable({"aarch64": paths["x86_64"]})

    def test_debug_fixtures_are_never_shipped(self):
        for marker in (b"LUMAPORT_LAYOUT_TEST", b"LUMAPORT_TEST_REPLAY"):
            self.path.write_bytes(bytes(256) + marker)
            with self.assertRaisesRegex(ValueError, "Test fixtures"):
                mac_executable({"aarch64": self.path})
            with self.assertRaisesRegex(ValueError, "Test fixtures"):
                windows_executable(self.path)

    def test_mac_bundle_localizes_network_permission_before_signing(self):
        root = self.path.parent
        executable = root / "aarch64-apple-darwin/release/lumaport"
        executable.parent.mkdir(parents=True)
        executable.write_bytes(struct.pack("<4I", 0xfeedfacf, MAC_ARCHES["aarch64"][0], 0, 2) + bytes(32))
        with patch("package.subprocess.run"):
            mac_bundle(root, root, "signer", "aarch64")
        contents = root / "LumaPort.app/Contents"
        info = plistlib.loads((contents / "Info.plist").read_bytes())
        self.assertEqual(info["CFBundleLocalizations"], ["en", "zh-Hans"])
        for locale, word in [("en", "mirroring"), ("zh-Hans", "屏幕镜像")]:
            strings = contents / f"Resources/{locale}.lproj/InfoPlist.strings"
            text = strings.read_text(encoding="utf-16")
            self.assertIn('"NSLocalNetworkUsageDescription"', text)
            self.assertIn(word, text)


class IconTests(unittest.TestCase):
    brand = Path(__file__).resolve().parents[1] / "assets/brand"

    def png_size(self, data):
        self.assertEqual(data[:8], b"\x89PNG\r\n\x1a\n")
        w, h = struct.unpack_from(">II", data, 16)
        self.assertEqual(w, h)
        return w

    def test_windows_taskbar_dpi_and_explorer(self):
        raw = (self.brand / "LumaPort.ico").read_bytes()
        reserved, kind, count = struct.unpack_from("<HHH", raw)
        self.assertEqual((reserved, kind), (0, 1))
        sizes = set()
        end = 6 + 16 * count
        for i in range(count):
            w, h, planes, bpp, size, offset = struct.unpack_from("<BBxxHHII", raw, 6 + i * 16)
            self.assertEqual((w, planes, bpp, offset), (h, 1, 32, end))
            w = w or 256
            sizes.add(w)
            end = offset + size
            payload = raw[offset:end]
            if payload.startswith(b"\x89PNG"):
                self.assertEqual(self.png_size(payload), w)
                if w == 256:
                    self.assertEqual(payload, (self.brand / "icon.png").read_bytes())
            else:
                self.assertEqual(struct.unpack_from("<III", payload), (40, w, w * 2))
                self.assertEqual(size, 40 + 4 * w * (w + (w + 31) // 32))
                self.assertTrue(any(payload[43:40 + 4 * w * w:4]))
        self.assertEqual(sizes, {16, 20, 24, 32, 40, 48, 64, 96, 128, 256})
        self.assertEqual(end, len(raw))

    def test_mac_icon_and_retina_sizes(self):
        raw = (self.brand / "LumaPort.icns").read_bytes()
        self.assertEqual(struct.unpack_from(">4sI", raw), (b"icns", len(raw)))
        offset, images = 8, {}
        while offset < len(raw):
            tag, size = struct.unpack_from(">4sI", raw, offset)
            self.assertGreater(size, 8)
            self.assertNotIn(tag, images)
            images[tag] = self.png_size(raw[offset + 8:offset + size])
            offset += size
        self.assertEqual(len(raw), offset)
        self.assertEqual(set(images.values()), {16, 32, 64, 128, 256, 512, 1024})
        for tag, w in [(b"ic11", 32), (b"ic12", 64), (b"ic13", 256), (b"ic14", 512), (b"ic10", 1024)]:
            self.assertEqual(images[tag], w)


if __name__ == "__main__":
    unittest.main()
