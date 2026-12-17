"""原创分栏注音探针。固定参考端和输入，逐项比较修复前后的 fl-tree/2。"""
import argparse
import json
from pathlib import Path
import subprocess
from tempfile import mkdtemp

ROOT = Path(__file__).resolve().parents[3]
VARIANT = "w1280-h720-dpr1-f16-lhnormal-hor-light-s1"
BASE = "div{columns:2;column-gap:0;width:640px;height:210px;column-fill:auto}p{margin:0 0 22px}"
BALANCE = "div{height:auto;column-fill:balance}"
SEQUENTIAL = "div{height:auto}"
COMMON = {
    "over": "", "lines": "", "mixed": "", "first": "", "nested": "",
    "margin": "p{margin:12px 0}", "padding": "p{padding-top:2px}",
    "border": "p{border-top:1px solid}", "tight": "div{height:111px}",
    "vertical": "div{writing-mode:vertical-rl;width:210px;height:640px}p{margin:0 0 0 22px}",
    "balanced": BALANCE,
    "force-margin": "p{margin:12px 0}p:nth-child(3n+1){break-before:column}",
}
AHEM = {
    "fixed": "p{height:35px}",
    "vlr": "div{writing-mode:vertical-lr;width:210px;height:640px}ruby{ruby-position:under}p{margin:0 22px 0 0}",
    "tall": "rt{font-size:20px}", "talllines": "rt{font-size:20px}",
    "columns": "div{column-fill:balance}", "container": SEQUENTIAL,
    "clone": "p{padding-top:2px;box-decoration-break:clone}",
    "no-columns": "div{columns:auto}", "nested-none": "div{columns:auto}",
    "nested-border": "section{border-top:1px solid}", "nested-padding": "section{padding-top:1px}",
    "nested-balanced": BALANCE, "nested-height": "section{height:50px}",
    "nested-forced": "section:nth-child(3n+1){break-before:column}",
    "balanced-zero": BALANCE + "p{margin:0}", "balanced-top": BALANCE + "p{margin:11px 0 0}",
    "balanced-under": BALANCE + "ruby{ruby-position:under}",
    "balanced-size": "div{height:210px;column-fill:balance}p{margin:0}",
    "sequential-zero": "p{margin:0}", "balanced-natural": BALANCE + "p{margin:0 0 1px}",
    "balanced-single": BALANCE, "sequential-natural": SEQUENTIAL + "p{margin:0}",
}
CJK = {
    "plain": "", "under": "ruby{ruby-position:under}",
    "top": "p{padding-top:5px}", "forced": "p:nth-child(3n+1){break-before:column}",
}


def cases():
    for family in ("ahem", "cjk"):
        rules = COMMON | (AHEM if family == "ahem" else CJK)
        if family == "ahem":
            head = ('<style>@font-face{font-family:A;src:url(../../crates/fl_engine/tests/corpus/assets/ahem.woff)}'
                    'body{margin:0;font:20px/1.5 A}rt{font-size:10px}')
            ruby, plain = "<ruby>X<rp>(</rp><rt>x</rt><rp>)</rp></ruby>Y", "A"
            for kind in ("nested", "plain", "list", "direct"):
                for margin in (0, 1, 3, 5, 22):
                    rules[f"{kind}-{margin}"] = f"div{{columns:auto}}p{{margin:0 0 {margin}px}}section{{margin:0}}"
        else:
            head = ('<link rel="stylesheet" href="../../conformance/fonts/fonts.css">'
                    '<style>body{margin:0;font:22px/1.65 var(--fl-font-han-simplified)}')
            ruby, plain = "雨。<ruby>水<rt>みず</rt></ruby>を注ぐ。", "素"
        block = f"<p>{ruby}</p>"
        for name, rule in rules.items():
            body = block * 16
            if name in ("lines", "talllines", "balanced-single", "mixed"):
                rows = [ruby, plain] * 9 if name == "mixed" else [ruby] * 16
                body = "<p>" + "<br>".join(rows) + "</p>"
            elif name.startswith("nested"):
                body = f"<section>{block}</section>" * 16
            elif name.startswith("list-"):
                body = f"<li>{block}</li>" * 16
            elif name.startswith("direct-"):
                body = f"<p>A</p><section>{block}</section>" * 8
            elif name == "first":
                body = f"<p>{plain}</p>" + block * 15
            elif name == "plain":
                body = "<p>雨。水を注ぐ。</p>" * 16
            yield f"{family}-{name}", f"<!doctype html>{head}{BASE}{rule}</style><div>{body}</div>"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for flag in ("node", "chrome", "before", "after", "differ"):
        parser.add_argument("--" + flag, type=Path, required=True)
    parser.add_argument("--metrics", choices=("directwrite", "freetype"), required=True)
    args = parser.parse_args()
    out = Path(mkdtemp(prefix="ruby-columns-", dir=ROOT / "target"))
    files = []
    for stem, source in cases():
        file = out / (stem + ".html")
        file.write_text(source, encoding="utf-8")
        files.append(file)
    if len({f.read_bytes() for f in files}) != 70:
        raise ValueError("分栏探针数不符或内容重复")
    matrix = ["--viewport", "1280x720", "--dpr", "1"]
    subprocess.run([args.node.resolve(strict=True), ROOT / "conformance/reference/extract.mjs",
                    "--chrome", args.chrome.resolve(strict=True), "--case-root", out,
                    "--out", out / "ref", *matrix, *files], check=True)
    counts = {}
    for file in files:
        ref = out / "ref" / file.stem / (VARIANT + ".json")
        row = []
        for label, engine in (("before", args.before), ("after", args.after)):
            actual = out / (file.stem + "-" + label + ".json")
            subprocess.run([engine.resolve(strict=True), file, "--case-id", file.name,
                            "--glyph-metrics", args.metrics, *matrix, "--out", actual], check=True)
            diff = subprocess.run([args.differ.resolve(strict=True), "diff", ref, actual], stdout=subprocess.PIPE)
            if diff.returncode not in (0, 1):
                diff.check_returncode()
            mismatches = json.loads(diff.stdout)
            if not isinstance(mismatches, list) or bool(mismatches) != bool(diff.returncode):
                raise ValueError("对照程序返回状态与差异列表不符")
            row.append(len(mismatches))
        counts[file.stem] = row
    report = out / "counts.json"
    report.write_text(json.dumps(counts, indent=2), encoding="utf-8")
    print(report)
    for i, name in enumerate(("修复前", "修复后")):
        print(name, "通过", sum(v[i] == 0 for v in counts.values()), "/", len(files),
              "差异项", sum(v[i] for v in counts.values()))
    regressions = [k for k, (a, b) in counts.items() if b > a]
    if regressions:
        raise SystemExit("差异增加：" + ", ".join(regressions))


if __name__ == "__main__":
    main()
