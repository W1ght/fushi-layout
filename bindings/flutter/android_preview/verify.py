"""检查 Android 宿主的架构、页对齐、APK 内容及体积，不执行待检查的二进制。"""
import argparse
import hashlib
import json
import struct
from pathlib import Path
from zipfile import ZipFile


ABIS = json.loads(Path(__file__).with_name("abis.json").read_text(encoding="utf8"))


def require(ok: bool, reason: str) -> None:
    if not ok:
        raise ValueError(reason)


def elf(data: bytes, row: dict) -> dict:
    # Android 的 ELF32/ELF64 使用小端序；预览程序是动态链接的 PIE。
    wide = row["bits"] == 64
    require(len(data) >= 64 and data[:7] == b"\x7fELF" + bytes([2 if wide else 1, 1, 1]),
            "无效的 Android ELF 或位数不符")
    kind, machine = struct.unpack_from("<HH", data, 16)
    require(kind == 3 and machine == row["machine"], "ELF 类型或 CPU 架构不符")
    offset, = struct.unpack_from("<Q" if wide else "<I", data, 32 if wide else 28)
    size, count = struct.unpack_from("<HH", data, 54 if wide else 42)
    require(size == (56 if wide else 32) and offset + size * count <= len(data),
            "ELF 程序头超出文件")
    alignments = []
    for i in range(count):
        base = offset + i * size
        segment, = struct.unpack_from("<I", data, base)
        if segment != 1:
            continue
        file_offset, address = struct.unpack_from("<QQ" if wide else "<II", data,
                                                   base + (8 if wide else 4))
        align, = struct.unpack_from("<Q" if wide else "<I", data, base + (48 if wide else 28))
        require(align >= (16384 if wide else 4096) and not align & (align - 1)
                and address % align == file_offset % align, "加载段对齐不符合目标要求")
        alignments.append(align)
    require(bool(alignments), "ELF 缺少加载段")
    return {"bytes": len(data), "alignment": min(alignments),
            "sha256": hashlib.sha256(data).hexdigest()}


def report(target: Path, apk: Path | None) -> dict:
    hosts = {}
    for row in ABIS:
        binary = target / row["rust"] / "release/examples/fl_view_host"
        hosts[row["abi"]] = elf(binary.read_bytes(), row)
    result = {"hosts": hosts}
    if apk is None:
        return result
    with ZipFile(apk) as z:
        names = z.namelist()
        require(len(names) == len(set(names)), "APK 内存在重复路径")
        expected = {row["abi"] for row in ABIS if row["flutter"]}
        actual = {name.split("/")[1] for name in names if name.startswith("lib/") and name.endswith(".so")}
        require(actual == expected, "APK 架构缺失或包含不支持的架构")
        for row in ABIS:
            if not row["flutter"]:
                continue
            abi = row["abi"]
            host = f"lib/{abi}/libfl_view_host.so"
            require(host in names and f"lib/{abi}/libflutter.so" in names, f"APK 原生库缺失 {abi}")
            require(elf(z.read(host), row) == hosts[abi], f"APK 宿主不匹配 {abi}")
            hosts[abi]["compressed_bytes"] = z.getinfo(host).compress_size
            hosts[abi]["flutter_bytes"] = elf(z.read(f"lib/{abi}/libflutter.so"), row)["bytes"]
        for name in ("NotoSansSC.ttf", "NotoSansJP.ttf", "NotoSerif.ttf", "NotoSansHebrew.ttf"):
            for rel in (f"fonts/files/{name}", f"{name}.OFL.txt"):
                asset = "assets/flutter_assets/" + rel
                require(asset in names and z.getinfo(asset).file_size > 0, "字体或许可缺失")
    result["apk"] = {"bytes": apk.stat().st_size, "sha256": hashlib.sha256(apk.read_bytes()).hexdigest()}
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", type=Path, default=Path("target"))
    parser.add_argument("--apk", type=Path)
    parser.add_argument("--out", type=Path)
    options = parser.parse_args()
    encoded = json.dumps(report(options.target, options.apk), indent=2, sort_keys=True)
    if options.out:
        options.out.write_text(encoded + "\n", encoding="utf8")
    print(encoded)
