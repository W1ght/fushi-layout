"""生成两章原创 EPUB，供阅读器真实输入链路做小规模回归。"""
import argparse
from pathlib import Path
from zipfile import ZIP_STORED, ZipFile, ZipInfo


def main() -> None:
    dest = Path(__file__).resolve().parents[2] / "out" / "reader-source" / "smoke.epub"
    parser = argparse.ArgumentParser()
    parser.add_argument("--extended", action="store_true", help="生成跨屏、重复句和混排定位语料")
    extended = parser.parse_args().extended
    if extended:
        dest = dest.with_name('extended.epub')
    dest.parent.mkdir(parents=True, exist_ok=True)
    entries = {
        "mimetype": 'application/epub+zip',
        "META-INF/container.xml": '<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="EPUB/package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
        "EPUB/package.opf": '<?xml version="1.0"?><package version="3.0" unique-identifier="id" xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>原创对照短篇</dc:title><dc:language>zh-CN</dc:language><dc:identifier id="id">fl-test-fushi-smoke</dc:identifier><meta property="dcterms:modified">2026-01-01T00:00:00Z</meta></metadata><manifest><item id="one" href="one.xhtml" media-type="application/xhtml+xml"/><item id="two" href="two.xhtml" media-type="application/xhtml+xml"/><item id="toc" href="nav.xhtml" properties="nav" media-type="application/xhtml+xml"/></manifest><spine page-progression-direction="ltr"><itemref idref="one"/><itemref idref="two"/></spine></package>',
        "EPUB/one.xhtml": '<?xml version="1.0" encoding="utf-8"?><!DOCTYPE html><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="zh-CN"><head><title>短篇</title></head><body><p>窗台上有两颗蓝色的玻璃珠。</p></body></html>',
        "EPUB/two.xhtml": '<?xml version="1.0" encoding="utf-8"?><!DOCTYPE html><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="zh-CN"><head><title>短篇</title></head><body><p>她用<ruby>水<rt>水</rt></ruby>浇了花。</p></body></html>',
        "EPUB/nav.xhtml": '<?xml version="1.0" encoding="utf-8"?><!DOCTYPE html><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="zh-CN"><head><title>短篇</title></head><body><nav epub:type="toc"><ol><li><a href="one.xhtml">窗台</a></li><li><a href="two.xhtml">花盆</a></li></ol></nav></body></html>',
    }
    if extended:
        entries["EPUB/package.opf"] = entries["EPUB/package.opf"].replace(
            "fl-test-fushi-smoke", "fl-test-fushi-extended")
        for file, body in [
            ("one", "窗边有两颗蓝色的玻璃珠。Don't move，Cafe&#x301; 2026。她把它们移到日历旁。"),
            ("two", "雨上がり。<ruby>水<rp>（</rp><rt>みず</rt><rp>）</rp></ruby>を注ぐ。<span>花盆</span>旁的路灯亮了。"),
        ]:
            path = f'EPUB/{file}.xhtml'
            paragraphs = ''.join(f'<p>第{i}节。{body}</p>' for i in range(1, 49))
            entries[path] = entries[path].split('<body>')[0] + '<body>' + paragraphs + '</body></html>'
    with ZipFile(dest, "w", compression=ZIP_STORED) as book:
        for name, text in entries.items():
            book.writestr(ZipInfo(name), text.encode("utf-8"))
    print(dest)


if __name__ == "__main__":
    main()
