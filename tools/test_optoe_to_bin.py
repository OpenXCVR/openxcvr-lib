"""Regression tests for capture converters (`optoe-to-bin`, `oom-to-bin`, `fboss-to-bin`)."""
import contextlib
import errno
import importlib.util
import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


def _load_tool(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(filename))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


capture = _load_tool("optoe_to_bin", "optoe-to-bin.py")
oom = _load_tool("oom_to_bin", "oom-to-bin.py")
fboss = _load_tool("fboss_to_bin", "fboss-to-bin.py")


class SysfsCaptureTests(unittest.TestCase):
    def test_single_file_sfp_a2h(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            eeprom = root / "0050"
            a0h, a2h = bytes(range(256)), bytes(reversed(range(256)))
            eeprom.write_bytes(a0h + a2h)
            capture.extract_sfp(root / "cap", interface=None, sysfs_a0h=eeprom, sysfs_a2h=None)
            self.assertEqual((root / "cap.a0h.bin").read_bytes(), a0h)
            self.assertEqual((root / "cap.a2h.bin").read_bytes(), a2h)

    def test_legacy_separate_a2h(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "0050").write_bytes(b"A" * 256)
            (root / "0051").write_bytes(b"B" * 256)
            capture.extract_sfp(root / "cap", interface=None, sysfs_a0h=root / "0050", sysfs_a2h=root / "0051")
            self.assertEqual((root / "cap.a2h.bin").read_bytes(), b"B" * 256)

    def test_enodata_is_skipped(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            eeprom = root / "0050"
            eeprom.write_bytes(b"L" * 128 + b"P" * 128)
            real_open = Path.open

            def opened(path, *args, **kwargs):
                if path == eeprom:
                    stream = real_open(path, *args, **kwargs)

                    class SparseFile:
                        def __enter__(self):
                            return self

                        def __exit__(self, *args):
                            stream.close()

                        def seek(self, offset):
                            if offset >= 256:
                                raise OSError(errno.ENODATA, "page absent")
                            return stream.seek(offset)

                        def read(self, length):
                            return stream.read(length)

                    return SparseFile()
                return real_open(path, *args, **kwargs)

            with patch.object(Path, "open", opened), contextlib.redirect_stderr(io.StringIO()) as log:
                files = capture.extract_paged(root / "cap", spec="cmis", interface=None, sysfs=eeprom, sfputil_port=None)
            self.assertEqual(len(files), 2)
            self.assertIn("skipping page", log.getvalue())

    def test_short_read_and_missing_file_are_read_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "short").write_bytes(b"x")
            for path in [root / "short", root / "missing"]:
                with self.assertRaises(capture.ReadError):
                    capture.read_via_sysfs(path)

    def test_ethtool_hex_and_sfputil_parsers(self):
        hex_dump = "0x0000: 18 52 00 03\n0x0004: aa bb cc dd\n"
        self.assertEqual(
            capture._parse_ethtool_hex(hex_dump, expected_bytes=8),
            bytes([0x18, 0x52, 0x00, 0x03, 0xAA, 0xBB, 0xCC, 0xDD]),
        )
        with self.assertRaises(capture.ReadError):
            capture._parse_ethtool_hex(hex_dump, expected_bytes=4)

        sfputil_dump = (
            "Page Lower:\n"
            "  0x00: 18 52 00 00\n"
            "Page 0x10:\n"
            "  0x80: 01 02 03 04\n"
        )
        pages = capture._parse_sfputil_pages(sfputil_dump)
        self.assertEqual(pages[-1], bytes([0x18, 0x52, 0x00, 0x00]))
        self.assertEqual(pages[0x10], bytes([0x01, 0x02, 0x03, 0x04]))

    def test_detect_spec_and_provenance_markdown(self):
        self.assertEqual(capture.detect_spec(bytes([0x18, 0x52])), "cmis")
        self.assertEqual(capture.detect_spec(bytes([0x11, 0x07])), "sff-8636")
        self.assertEqual(capture.detect_spec(bytes([0x03, 0x04])), "sff-8472")
        with self.assertRaises(capture.ReadError):
            capture.detect_spec(b"")
        with self.assertRaises(capture.ReadError):
            capture.detect_spec(bytes([0xFE]))

        p00 = bytearray(128)
        p00[0] = 0x18
        p00[1:17] = b"ACME            "
        p00[17:20] = bytes([0x00, 0x11, 0x22])
        md = capture.render_provenance_md(
            Path("/tmp/sample-cmis"),
            "cmis",
            bytes([0x18, 0x53]),
            bytes(p00),
            captured_from={"sysfs": "/sys/bus/i2c/devices/1-0050/eeprom"},
            notes="unit test note",
        )
        self.assertIn("`0x18` (QSFP-DD)", md)
        self.assertIn("Lower:1 = 0x53 (5.3)", md)
        self.assertIn("`ACME`", md)
        self.assertIn("`00:11:22`", md)
        self.assertIn("unit test note", md)


class OomToBinTests(unittest.TestCase):
    def test_raw_128_byte_sfp_eeprom_blob(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            raw = bytes([0x03]) + bytes(range(1, 128))
            src = root / "EEPROM.txt"
            src.write_bytes(raw)
            with contextlib.redirect_stdout(io.StringIO()):
                rc = oom.main([str(src), str(root / "sfp")])
            self.assertEqual(rc, 0)
            self.assertEqual((root / "sfp.a0h.bin").read_bytes(), raw)

    def test_fcc_setup_concatenates_tables_0_and_1(self):
        t0 = bytes(range(128))
        t1 = bytes(reversed(range(128)))

        def fmt_words(buf: bytes) -> str:
            lines = []
            for off in range(0, len(buf), 16):
                words = " ".join(buf[off + i : off + i + 4].hex().upper() for i in range(0, 16, 4))
                lines.append(f"{off:04X}: {words}")
            return "\n".join(lines)

        text = (
            ";FCC SETUP\n;FORMAT: 1\n"
            ";Table: 0\n;Total bytes: 128\n" + fmt_words(t0) + "\n"
            ";Table: 1\n;Total bytes: 128\n" + fmt_words(t1) + "\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "FCCABY.txt"
            src.write_text(text, encoding="ascii")
            with contextlib.redirect_stdout(io.StringIO()):
                rc = oom.main([str(src), str(root / "sfp")])
            self.assertEqual(rc, 0)
            self.assertEqual((root / "sfp.a2h.bin").read_bytes(), t0 + t1)

    def test_eeprom_setup_qsfp_pages_and_unknown_page_warning(self):
        lower = bytes([0x11]) + bytes(127)
        page00 = bytes([0xAA]) * 128
        page99 = bytes([0xBB]) * 128

        def fmt_bytes(buf: bytes) -> str:
            return "\n".join(
                f"{off:04X}: " + " ".join(f"{b:02X}" for b in buf[off : off + 16])
                for off in range(0, len(buf), 16)
            )

        text = (
            "EEPROM Setup\nFORMAT 1\n"
            "!Index: Table 0x0000: 0x00\n!Bytes: 00 - 7F\n" + fmt_bytes(lower) + "\n"
            "!Index: Table 0x0001: 0x00\n!Bytes: 80 - FF\n" + fmt_bytes(page00) + "\n"
            "!Index: Table 0x0002: 0x99\n!Bytes: 80 - FF\n" + fmt_bytes(page99) + "\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "qsfp.txt"
            src.write_text(text, encoding="ascii")
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as err:
                rc = oom.main([str(src), str(root / "qsfp")])
            self.assertEqual(rc, 0)
            self.assertEqual((root / "qsfp.lower.bin").read_bytes(), lower)
            self.assertEqual((root / "qsfp.page-00h.bin").read_bytes(), page00)
            self.assertFalse((root / "qsfp.page-99h.bin").exists())
            self.assertIn("skipping unknown page 0x99", err.getvalue())

    def test_unrecognized_format_and_odd_hex_raise(self):
        with self.assertRaises(ValueError):
            oom.detect_format("not an oom file")
        with self.assertRaises(ValueError):
            oom._bytes_from_data_line("0000: ABC", group_size=4)


class FbossToBinTests(unittest.TestCase):
    @staticmethod
    def _cpp_array(name: str, data: bytes) -> str:
        body = ", ".join(f"0x{b:02x}" for b in data)
        return f"const std::array<uint8_t, 128> {name} = {{{body}}};\n"

    def _sample_cpp(self) -> tuple[str, bytes, bytes, bytes]:
        lower_exact = bytes([0x18, 0x53]) + bytes(126)
        p00_exact = bytes([0x18]) + bytes(127)
        lower_prox = bytes([0x19, 0x40]) + bytes(126)
        p10_prox = bytes([0x55]) * 128
        src = (
            self._cpp_array("kCmis800GZrLowerA0", lower_exact)
            + self._cpp_array("kCmis800GZrPage00", p00_exact)
            + "const std::map<int, std::array<uint8_t, 128>> kCmis800GZrUpperPagesA0 = {\n"
            "  {0x00, kCmis800GZrPage00},\n"
            "};\n"
            + self._cpp_array("kCmis400G2xDr4Lower", lower_prox)
            + self._cpp_array("kCmis2x400GDr4Page10", p10_prox)
            + "const std::map<int, std::array<uint8_t, 128>> kCmis2x400GDr4UpperPagesA0 = {\n"
            "  {0x10, kCmis2x400GDr4Page10},\n"
            "};\n"
        )
        return src, lower_exact, p00_exact, p10_prox

    def test_list_and_extract_exact_and_proximity_pairs(self):
        src, lower_exact, p00_exact, p10_prox = self._sample_cpp()
        rows = fboss.list_cmis_fixtures(src)
        by_id = {r[0]: r for r in rows}
        self.assertEqual(set(by_id), {"kCmis800GZr", "kCmis400G2xDr4"})
        self.assertEqual(by_id["kCmis800GZr"][1:4], (0x18, 0x53, [0x00]))
        self.assertEqual(by_id["kCmis400G2xDr4"][1:4], (0x19, 0x40, [0x10]))

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cpp = root / "FakeTransceiverImpl.cpp"
            cpp.write_text(src, encoding="utf-8")

            out_list = io.StringIO()
            with contextlib.redirect_stdout(out_list):
                self.assertEqual(fboss.main([str(cpp), "--list"]), 0)
            self.assertIn("kCmis800GZr", out_list.getvalue())
            self.assertIn("5.3", out_list.getvalue())
            self.assertIn("QSFP-DD", out_list.getvalue())

            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(fboss.main([str(cpp), "kCmis800GZr", str(root / "zr")]), 0)
            self.assertEqual((root / "zr.lower.bin").read_bytes(), lower_exact)
            self.assertEqual((root / "zr.page-00h.bin").read_bytes(), p00_exact)

            err = io.StringIO()
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(err):
                self.assertEqual(fboss.main([str(cpp), "kCmis400G2xDr4", str(root / "dr4")]), 0)
            self.assertIn("paired by proximity", err.getvalue())
            self.assertEqual((root / "dr4.page-10h.bin").read_bytes(), p10_prox)


if __name__ == "__main__":
    unittest.main()
