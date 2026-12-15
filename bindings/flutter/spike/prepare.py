"""生成 H0 测试输入。仅接受锁定字体、纯色背景、未旋转的横排字形。"""
import hashlib
import json
import subprocess
import sys
import time
from pathlib import Path
from fontTools.pens.basePen import BasePen
from fontTools.ttLib import TTFont


class Outline(BasePen):
    def __init__(self, glyphs):
        super().__init__(glyphs)
        self.ops = []

    def _moveTo(self, p):
        self.ops.append(["M", *p])

    def _lineTo(self, p):
        self.ops.append(["L", *p])

    def _qCurveToOne(self, p, q):
        self.ops.append(["Q", *p, *q])

    def _curveToOne(self, p, q, r):
        self.ops.append(["C", *p, *q, *r])

    def _closePath(self):
        self.ops.append(["Z"])


def prepare(binary: Path) -> None:
    root = Path(__file__).resolve().parents[3]
    out = Path(__file__).parent / "build" / "probe"
    out.mkdir(parents=True, exist_ok=True)
    start = time.perf_counter()
    subprocess.run([
        binary.resolve(), "conformance/corpus/smoke/japanese/horizontal.html",
        "--viewport", "360x640", "--dpr", "3", "--frame-out", out / "frame.json",
        "--png-out", out / "cpu.png", "--out", out / "tree.json",
    ], cwd=root, check=True)
    print(f"引擎进程启动至输出 PNG、帧和布局树 {(time.perf_counter()-start)*1000:.1f} ms")
    frame = json.loads((out / "frame.json").read_text(encoding="utf8"))
    font_path = root / "conformance/fonts/files/NotoSansJP.ttf"
    if len(frame["fonts"]) != 1 or hashlib.sha256(font_path.read_bytes()).hexdigest() != frame["fonts"][0]["sha256"]:
        raise ValueError("当前原型只支持锁定的日文字体")
    font = TTFont(font_path)
    glyphs = font.getGlyphSet(location={"wght": 400})
    paths, draws = {}, []
    for i, cmd in enumerate(frame["commands"]):
        if i == 0 and cmd["op"] == "box" and cmd["color"] == [255]*4:
            continue
        if (cmd["op"] != "glyph_run" or cmd["linear"] != [1, 0, 0, 1]
                or cmd["color"] != [17, 17, 17, 255] or cmd["font_weight"] != 400):
            raise ValueError(f"不支持的绘制命令 {i}")
        for g in cmd["glyphs"]:
            key = f'{g["glyph_id"]}-{cmd["font_size"]}'
            if key not in paths:
                pen = Outline(glyphs)
                glyphs[font.getGlyphName(g["glyph_id"])].draw(pen)
                paths[key] = [cmd["font_size"]*frame["dpr"]/font["head"].unitsPerEm, pen.ops]
            draws.append([key, g["x"]*frame["dpr"], g["y"]*frame["dpr"]])
    if not draws:
        raise ValueError("没有可测字形")
    (out / "paths.json").write_text(json.dumps({"paths": paths, "draws": draws}), encoding="utf8")


if __name__ == "__main__":
    prepare(Path(sys.argv[1]))
