"""准备锁定的 W3C EPUB 子集，独立检查宿主导出的书脊元数据。仅用 Python 标准库。"""
from __future__ import annotations

import argparse
import hashlib
import json
import sys
from pathlib import Path
from urllib.request import urlopen
from xml.etree import ElementTree as ET
from zipfile import ZIP_STORED, ZipFile, ZipInfo

HERE = Path(__file__).resolve().parent
WORK = HERE.parents[1] / "out" / "reader-w3c"
# 锁定清单只登记一次（conformance/corpus/epub/epub-tests.json），这里只取带 spine 检查的用例。
MANIFEST = json.loads(
    (HERE.parents[1] / "corpus" / "epub" / "epub-tests.json").read_text(encoding="utf-8"))
UPSTREAM = MANIFEST["upstream"]
ROOT = f"https://raw.githubusercontent.com/w3c/epub-tests/{UPSTREAM['commit']}/"
LOCK = {UPSTREAM["license_notice"]: UPSTREAM["license_notice_sha256"]}
for _case in MANIFEST["cases"]:
    if "spine" in _case["checks"]:
        for _rel, _sha in _case["files"].items():
            LOCK[f"{_case['upstream']}/{_rel}"] = _sha


def verified_source(path: str, offline: bool) -> bytes:
    """只读取清单内的固定路径，写缓存之前和每次复用时都核对摘要。"""
    dest = WORK / "cache" / path
    if not dest.resolve().is_relative_to((WORK / "cache").resolve()):
        raise ValueError("资源超出缓存")
    if dest.exists() or offline:
        data = dest.read_bytes()
    else:
        with urlopen(ROOT + path, timeout=60) as resp:
            data = resp.read()
    if hashlib.sha256(data).hexdigest() != LOCK[path]:
        raise ValueError(f"文件摘要不符 {path}")
    if not dest.exists():
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(data)
    return data


def expected(package: bytes) -> dict:
    """按 OPF 解析顺序、线性标志和方向，保留同一资源的多次引用。"""
    root = ET.fromstring(package)
    items = {item.attrib["id"]: item.attrib["href"]
             for item in root.findall("{*}manifest/{*}item")}
    spine = root.find("{*}spine")
    if spine is None or not len(spine):
        raise ValueError("书脊为空")
    return {
        "direction": spine.get("page-progression-direction", "default"),
        "chapters": [
            (items[item.attrib["idref"]], item.get("linear", "yes") != "no")
            for item in spine.findall("{*}itemref")
        ],
    }


def prepare(offline: bool) -> dict:
    """生成有确定顺序和时间戳的 EPUB。原始文档与许可不写入版本库。"""
    if not WORK.resolve().is_relative_to((HERE.parents[1] / "out").resolve()):
        raise ValueError("输出目录非法")
    verified_source(UPSTREAM["license_notice"], offline)
    cases = sorted({p.split("/")[1] for p in LOCK if p.startswith("tests/")})
    if not cases:
        raise ValueError("测试集为空")
    output = WORK / "books"
    output.mkdir(parents=True, exist_ok=True)
    cases_expected = {}
    for name in cases:
        prefix = f"tests/{name}/"
        files = {path.removeprefix(prefix): verified_source(path, offline)
                 for path in LOCK if path.startswith(prefix)}
        if files.get("mimetype") != b"application/epub+zip":
            raise ValueError(f"{name} 的 mimetype 无效")
        cases_expected[name] = expected(files["EPUB/package.opf"])
        with ZipFile(output / (name + ".epub"), "w", compression=ZIP_STORED) as book:
            for path in ["mimetype", *sorted(set(files) - {"mimetype"})]:
                book.writestr(ZipInfo(path), files[path])
    return cases_expected


def check_host(host: Path, expected_books: dict) -> bool:
    """只检查书脊元数据，不把翻页、非线性链接激活或分页行为记作已测。"""
    manifest = json.loads((host / "manifest.json").read_text(encoding="utf-8"))
    job = json.loads((host / "job.json").read_text(encoding="utf-8"))
    books = {b["id"]: b for b in manifest["books"]}
    results = {}
    for entry in job["books"]:
        name = Path(entry["epub"]).stem
        if name not in expected_books or name in results:
            raise ValueError("请传入只含本套 W3C EPUB 的宿主输出")
        book = books[entry["id"]]
        chapters = book["chapters"]
        if [c["index"] for c in chapters] != list(range(book["chapterCount"])):
            raise ValueError("请完整抽取所有章节")
        actual = [(Path(ch["path"]).name, ch["linear"]) for ch in chapters]
        target = expected_books[name]
        results[name] = {
            "order": [c[0] for c in actual] == [c[0] for c in target["chapters"]],
            "linear": [c[1] for c in actual] == [c[1] for c in target["chapters"]],
            "direction": (book["pageProgressionDirection"] or "default") == target["direction"],
        }
    if set(results) != set(expected_books):
        raise ValueError("宿主没有导出全部用例")
    # 结果格式 fl-epub-rs/1 见 docs/pagination.md「对照方式」。
    report = {"schema": "fl-epub-rs/1", "commit": UPSTREAM["commit"], "results": results}
    print(json.dumps(report, ensure_ascii=False, indent=2))
    return all(all(row.values()) for row in results.values())


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="仅用本地缓存，缺文件即失败")
    parser.add_argument("--check-host", type=Path, help="比对 prepare 完整导出的书脊元数据")
    args = parser.parse_args()
    cases = prepare(args.offline)
    print(f"EPUB 测试书 {len(cases)} 本，目录 {WORK / 'books'}", file=sys.stderr)
    if args.check_host and not check_host(args.check_host, cases):
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
