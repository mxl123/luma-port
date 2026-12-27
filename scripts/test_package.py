"""Guard distribution archives against debug fixtures and wrong target binaries."""
import struct
import tempfile
import unittest
from pathlib import Path

from package import MAC_ARCHES, mac_executable, windows_executable


class ReleaseBinaryTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.path = Path(self.tmp.name) / "lumaport"

    def test_windows_architecture_subsystem_and_offsets(self):
        pe = 128
        exe = bytearray(512)
        exe[:2] = b"MZ"
        struct.pack_into("<I", exe, 60, pe)
        struct.pack_into("<4sH", exe, pe, b"PE\0\0", 0x8664)
        struct.pack_into("<H", exe, pe+24, 0x20b)
        struct.pack_into("<H", exe, pe+92, 2)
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


if __name__ == "__main__":
    unittest.main()
