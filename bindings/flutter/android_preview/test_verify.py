"""离线验证架构、页对齐和 APK 内容。"""
import struct
import tempfile
import unittest
from pathlib import Path
from zipfile import ZipFile

from verify import ABIS, elf, report


def sample(row: dict) -> bytes:
    wide = row["bits"] == 64
    buf = bytearray(128)
    buf[:7] = b"\x7fELF" + bytes([2 if wide else 1, 1, 1])
    struct.pack_into("<HH", buf, 16, 3, row["machine"])
    struct.pack_into("<Q" if wide else "<I", buf, 32 if wide else 28, 64)
    struct.pack_into("<HH", buf, 54 if wide else 42, 56 if wide else 32, 1)
    struct.pack_into("<I", buf, 64, 1)
    struct.pack_into("<I", buf, 64 + (48 if wide else 28), 16384 if wide else 4096)
    return bytes(buf)


class AndroidHostTests(unittest.TestCase):
    def test_architecture_and_headers(self) -> None:
        self.assertEqual({row["abi"] for row in ABIS}, {"arm64-v8a", "armeabi-v7a", "x86", "x86_64"})
        for row in ABIS:
            data = sample(row)
            self.assertEqual(elf(data, row)["bytes"], 128)
            for other in ABIS:
                if row != other:
                    with self.assertRaises(ValueError):
                        elf(data, other)
            for length in [0, 63, 80]:
                with self.assertRaises(ValueError):
                    elf(data[:length], row)
            short = bytearray(data)
            struct.pack_into("<I", short, 64 + (48 if row["bits"] == 64 else 28), 2048)
            with self.assertRaises(ValueError):
                elf(short, row)

    def test_mismatched_apk(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for row in ABIS:
                host = root / row["rust"] / "release/examples/fl_view_host"
                host.parent.mkdir(parents=True)
                host.write_bytes(sample(row))
            self.assertEqual(len(report(root, None)["hosts"]), 4)
            apk = root / "demo.apk"
            for variant in ["missing", "extra", "wrong_host", "missing_host", "no_license", "ok"]:
                with ZipFile(apk, "w") as z:
                    for row in ABIS:
                        if not row["flutter"] and variant != "extra":
                            continue
                        if variant == "missing" and row["abi"] == "armeabi-v7a":
                            continue
                        data = sample(row)
                        path = "lib/" + row["abi"]
                        z.writestr(path + "/libflutter.so", data)
                        if variant == "missing_host" and row["abi"] == "arm64-v8a":
                            continue
                        z.writestr(path + "/libfl_view_host.so",
                                   data + b"changed" if variant == "wrong_host" else data)
                    for font in ("NotoSansSC", "NotoSansJP", "NotoSerif", "NotoSansHebrew"):
                        z.writestr(f"assets/flutter_assets/fonts/files/{font}.ttf", b"font")
                        if variant != "no_license":
                            z.writestr(f"assets/flutter_assets/{font}.ttf.OFL.txt", b"license")
                if variant == "ok":
                    result = report(root, apk)
                    self.assertEqual(result["apk"]["bytes"], apk.stat().st_size)
                    self.assertEqual({k for k, v in result["hosts"].items() if "flutter_bytes" in v},
                                     {"arm64-v8a", "armeabi-v7a", "x86_64"})
                else:
                    with self.assertRaises(ValueError):
                        report(root, apk)


if __name__ == "__main__":
    unittest.main()
