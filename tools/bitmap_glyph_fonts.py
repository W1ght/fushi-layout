"""生成语料 conformance/corpus/features/emoji/bitmap-glyphs.html 用的三套原创位图字体。

- FL Bitmap CBDT：CBDT/CBLC，PNG（imageFormat 17），两个 strike（20、100 ppem），字形只有空轮廓；
- FL Bitmap Sbix：sbix，PNG，两个 strike（40、160 ppem），带矩形 glyf 轮廓（sbix 的原点取 glyf yMin），
  其中 B 带非零 originOffset；
- FL Bitmap Gray：CBDT/CBLC 8 位灰度（imageFormat 1，字节对齐），三个 strike（16、32、48 ppem），
  带矩形轮廓——Fontations 只在 strike 与请求字号四舍五入相等时用单色位图，其余字号画轮廓。

位图图案全部由本脚本绘制（同心环、半透明斜纹、1 像素棋盘、奇数尺寸渐变等），用来覆盖
strike 选取、最近 mip 层、2 抽头 / 1-2-1 下采样、定点双线性与预乘透明度。

用法（fontTools 4.69.1、Pillow 13.0.0）：
    python tools/bitmap_glyph_fonts.py conformance/corpus/features/emoji/bitmap-glyphs.html
输出与字体都是确定的（head 时间戳固定、PNG 用固定压缩参数）。
"""

import base64
import io
import struct
import sys
from pathlib import Path

from fontTools.fontBuilder import FontBuilder
from fontTools.pens.ttGlyphPen import TTGlyphPen
from fontTools.ttLib.tables.DefaultTable import DefaultTable
from PIL import Image, ImageDraw

UPEM = 1000
ASCENT = 880
DESCENT = -120
# 2026-12-14 00:00:00 UTC，自 1904-01-01 起的秒数（head.created / modified）。
TIMESTAMP = 3_848_515_200


def png_bytes(image):
    out = io.BytesIO()
    image.save(out, format="PNG", compress_level=9, optimize=False)
    return out.getvalue()


# ---------------------------------------------------------------------------------------------
# 图案
# ---------------------------------------------------------------------------------------------

def rings(size):
    """同心环：硬边、不抗锯齿，缩小时考验 mip 与双线性。"""
    image = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)
    colors = [(208, 58, 47, 255), (242, 193, 78, 255), (45, 125, 210, 255), (30, 30, 30, 255)]
    steps = 7
    for i in range(steps):
        inset = round(i * size / (2 * steps))
        draw.ellipse([inset, inset, size - 1 - inset, size - 1 - inset], fill=colors[i % len(colors)])
    return image


def stripes(size):
    """45° 斜纹，不透明与半透明交替（预乘后再采样）。"""
    image = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    period = max(4, size // 6)
    for y in range(size):
        for x in range(size):
            band = ((x + y) // (period // 2)) % 2
            if band == 0:
                image.putpixel((x, y), (20, 140, 90, 255))
            else:
                image.putpixel((x, y), (230, 90, 160, 128))
    return image


def checker(size):
    """中央 1 像素黑白棋盘，外框为横向灰阶：盒式下采样把棋盘压成中灰。"""
    image = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    border = max(2, size // 8)
    for y in range(size):
        for x in range(size):
            if border <= x < size - border and border <= y < size - border:
                v = 255 if (x + y) % 2 == 0 else 0
                image.putpixel((x, y), (v, v, v, 255))
            else:
                g = round(255 * x / max(1, size - 1))
                image.putpixel((x, y), (g, 64, 255 - g, 255))
    return image


def odd_gradient(width, height):
    """奇数宽高：横向色相渐变、纵向透明度渐变（1-2-1 三抽头下采样）。"""
    image = Image.new("RGBA", (width, height), (0, 0, 0, 0))
    for y in range(height):
        alpha = round(255 * (y + 1) / height)
        for x in range(width):
            t = x / max(1, width - 1)
            r = round(255 * (1 - t))
            g = round(255 * (1 - abs(2 * t - 1)))
            b = round(255 * t)
            image.putpixel((x, y), (r, g, b, alpha))
    return image


def gray_disc(size):
    """8 位灰度：径向覆盖率渐变。"""
    data = bytearray()
    c = (size - 1) / 2
    for y in range(size):
        for x in range(size):
            d = ((x - c) ** 2 + (y - c) ** 2) ** 0.5 / (size / 2)
            data.append(max(0, min(255, round(255 * (1 - d)))))
    return bytes(data)


def gray_bars(size):
    """8 位灰度：竖条，覆盖率 255 / 96 交替。"""
    data = bytearray()
    for y in range(size):
        for x in range(size):
            data.append(255 if (x // max(1, size // 8)) % 2 == 0 else 96)
    return bytes(data)


def gray_frame(size):
    """8 位灰度：两像素宽方框加中心点。"""
    data = bytearray()
    for y in range(size):
        for x in range(size):
            edge = min(x, y, size - 1 - x, size - 1 - y)
            centre = abs(x - size // 2) <= 1 and abs(y - size // 2) <= 1
            data.append(255 if edge < 2 or centre else 0)
    return bytes(data)


# ---------------------------------------------------------------------------------------------
# 表
# ---------------------------------------------------------------------------------------------

def line_metrics(ppem, width_max):
    """SbitLineMetrics（12 字节）。"""
    ascender = round(ppem * ASCENT / UPEM)
    descender = round(ppem * DESCENT / UPEM)
    return struct.pack(">bbBbbbbbbbbb", ascender, descender, width_max, 1, 0, 0, 0, 0, 0, 0, 0, 0)


def build_cblc_cbdt(strikes, bit_depth, image_format):
    """strikes：[(ppem, first_gid, [(small_metrics, payload)])]。返回 (CBLC, CBDT)。

    每个 strike 一张 IndexSubTable format 1（uint32 偏移）；imageFormat 17 的数据是 PNG 长度加 PNG，
    imageFormat 1 是字节对齐的位图行。
    """
    cbdt = bytearray(struct.pack(">HH", 3, 0))
    header_size = 8 + 48 * len(strikes)
    sizes = bytearray()
    subtables = bytearray()
    for ppem, first, glyphs in strikes:
        image_data_offset = len(cbdt)
        offsets = []
        for (height, width, bx, by, advance), payload in glyphs:
            offsets.append(len(cbdt) - image_data_offset)
            cbdt += struct.pack(">BBbbB", height, width, bx, by, advance)
            if image_format == 17:
                cbdt += struct.pack(">I", len(payload))
            cbdt += payload
        offsets.append(len(cbdt) - image_data_offset)
        last = first + len(glyphs) - 1
        array_offset = header_size + len(subtables)
        array = struct.pack(">HHI", first, last, 8)
        table = struct.pack(">HHI", 1, image_format, image_data_offset)
        table += b"".join(struct.pack(">I", o) for o in offsets)
        subtables += array + table
        width_max = max(m[1] for m, _ in glyphs)
        sizes += struct.pack(">IIII", array_offset, len(array) + len(table), 1, 0)
        sizes += line_metrics(ppem, width_max) + line_metrics(ppem, width_max)
        sizes += struct.pack(">HHBBBb", first, last, ppem, ppem, bit_depth, 1)
    cblc = struct.pack(">HHI", 3, 0, len(strikes)) + bytes(sizes) + bytes(subtables)
    return cblc, bytes(cbdt)


def build_sbix(num_glyphs, strikes):
    """strikes：[(ppem, {gid: (origin_x, origin_y, png)})]。"""
    header = struct.pack(">HHI", 1, 1, len(strikes))
    offset = len(header) + 4 * len(strikes)
    strike_offsets = []
    blobs = []
    for ppem, glyphs in strikes:
        strike_offsets.append(offset)
        data = bytearray()
        offsets = []
        base = 4 + 4 * (num_glyphs + 1)
        for gid in range(num_glyphs):
            offsets.append(base + len(data))
            if gid in glyphs:
                ox, oy, png = glyphs[gid]
                data += struct.pack(">hh4s", ox, oy, b"png ") + png
        offsets.append(base + len(data))
        blob = struct.pack(">HH", ppem, 72) + b"".join(struct.pack(">I", o) for o in offsets) + data
        blobs.append(blob)
        offset += len(blob)
    return header + b"".join(struct.pack(">I", o) for o in strike_offsets) + b"".join(blobs)


def rect_glyph(x0, y0, x1, y1):
    pen = TTGlyphPen(None)
    pen.moveTo((x0, y0))
    pen.lineTo((x0, y1))
    pen.lineTo((x1, y1))
    pen.lineTo((x1, y0))
    pen.closePath()
    return pen.glyph()


def empty_glyph():
    return TTGlyphPen(None).glyph()


def font(family, letters, outlines, extra_tables):
    """letters：映射到 gid 2.. 的字符。outlines：gid → glyf 字形（None 为空轮廓）。"""
    order = [".notdef", "space"] + [f"g{c}" for c in letters]
    fb = FontBuilder(UPEM, isTTF=True)
    fb.setupGlyphOrder(order)
    cmap = {0x20: "space"}
    cmap.update({ord(c): f"g{c}" for c in letters})
    fb.setupCharacterMap(cmap)
    glyphs = {}
    metrics = {}
    for gid, name in enumerate(order):
        glyph = outlines.get(gid)
        glyphs[name] = glyph if glyph is not None else empty_glyph()
        lsb = 0
        if glyph is not None:
            glyph.recalcBounds(None)
            lsb = glyph.xMin
        metrics[name] = (UPEM if gid >= 2 else UPEM // 4, lsb)
    fb.setupGlyf(glyphs)
    fb.setupHorizontalMetrics(metrics)
    fb.setupHorizontalHeader(ascent=ASCENT, descent=DESCENT)
    fb.setupNameTable({"familyName": family, "styleName": "Regular"})
    fb.setupOS2(
        sTypoAscender=ASCENT,
        sTypoDescender=DESCENT,
        sTypoLineGap=0,
        usWinAscent=ASCENT,
        usWinDescent=-DESCENT,
    )
    fb.setupPost()
    head = fb.font["head"]
    head.created = TIMESTAMP
    head.modified = TIMESTAMP
    for tag, data in extra_tables.items():
        table = DefaultTable(tag)
        table.data = data
        fb.font[tag] = table
    fb.font.recalcTimestamp = False
    out = io.BytesIO()
    fb.font.save(out)
    return out.getvalue()


def cbdt_font():
    strikes = []
    for ppem in (20, 100):
        bearing = round(ppem * ASCENT / UPEM)
        glyphs = []
        for draw in (rings, stripes, checker):
            image = draw(ppem)
            glyphs.append(((ppem, ppem, 0, bearing, ppem), png_bytes(image)))
        w, h = (19, 15) if ppem == 20 else (99, 77)
        glyphs.append(((h, w, 1, round(bearing * 0.8), ppem), png_bytes(odd_gradient(w, h))))
        strikes.append((ppem, 2, glyphs))
    cblc, cbdt = build_cblc_cbdt(strikes, 32, 17)
    return font("FL Bitmap CBDT", "ABCD", {}, {"CBLC": cblc, "CBDT": cbdt})


def sbix_font():
    strikes = []
    for ppem in (40, 160):
        k = ppem // 40
        strikes.append(
            (
                ppem,
                {
                    2: (0, 0, png_bytes(rings(ppem))),
                    3: (3 * k, -2 * k, png_bytes(stripes(ppem))),
                    4: (0, 0, png_bytes(odd_gradient(ppem - 1, ppem * 3 // 4 + 1))),
                },
            )
        )
    outline = {gid: rect_glyph(0, DESCENT, UPEM, ASCENT) for gid in (2, 3, 4)}
    return font("FL Bitmap Sbix", "ABC", outline, {"sbix": build_sbix(5, strikes)})


def gray_font():
    strikes = []
    for ppem in (16, 32, 48):
        bearing = round(ppem * ASCENT / UPEM)
        glyphs = [
            ((ppem, ppem, 0, bearing, ppem), draw(ppem))
            for draw in (gray_disc, gray_bars, gray_frame)
        ]
        strikes.append((ppem, 2, glyphs))
    cblc, cbdt = build_cblc_cbdt(strikes, 8, 1)
    outline = {gid: rect_glyph(100, 0, 900, 700) for gid in (2, 3, 4)}
    return font("FL Bitmap Gray", "ABC", outline, {"CBLC": cblc, "CBDT": cbdt})


def data_url(data):
    return "data:font/ttf;base64," + base64.b64encode(data).decode("ascii")


PAGE = """<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="fl-features" content="emoji/bitmap-glyphs">
<title>Bitmap glyphs: CBDT PNG, sbix and 8-bit grey strikes scaled with linear filtering and nearest mipmaps</title>
<link rel="stylesheet" href="../../../fonts/fonts.css">
<!-- 三套字体由 tools/bitmap_glyph_fonts.py 生成（原创图案），不要手改下面的 base64。 -->
<style>
@font-face {{ font-family: "FL Bitmap CBDT"; src: url("{cbdt}"); }}
@font-face {{ font-family: "FL Bitmap Sbix"; src: url("{sbix}"); }}
@font-face {{ font-family: "FL Bitmap Gray"; src: url("{gray}"); }}
body {{ margin: 8px; font-family: var(--fl-font-latin); line-height: 1.25; }}
.cbdt {{ font-family: "FL Bitmap CBDT", var(--fl-font-latin); }}
.sbix {{ font-family: "FL Bitmap Sbix", var(--fl-font-latin); }}
.gray {{ font-family: "FL Bitmap Gray", var(--fl-font-latin); }}
.v {{ writing-mode: vertical-rl; height: 6em; display: inline-block; }}
.up {{ text-orientation: upright; }}
p {{ margin: 0 0 4px; }}
</style>
</head>
<body>
<p class="cbdt" style="font-size:12px">ABCD AB</p>
<p class="cbdt" style="font-size:16.4px">ABCD BA</p>
<p class="cbdt" style="font-size:23px">ABCD</p>
<p class="cbdt" style="font-size:41px">ABCD</p>
<p class="cbdt" style="font-size:100px">AC</p>
<p class="cbdt" style="font-size:130px">D</p>
<p class="cbdt" style="font-size:20px; opacity:0.6">AB<span style="color:#c00">CD</span></p>
<p class="sbix" style="font-size:30px">ABC CBA</p>
<p class="sbix" style="font-size:64px">ABC</p>
<p class="sbix" style="font-size:157px">B</p>
<p class="gray" style="font-size:16px; color:#1a5fb4">ABC ABC</p>
<p class="gray" style="font-size:16px; color:rgba(200,40,40,0.5)">CBA</p>
<p class="gray" style="font-size:20px">ABC</p>
<p class="gray" style="font-size:24px; color:#2b8a3e">ABC</p>
<span class="cbdt v" style="font-size:24px">ABCD</span>
<span class="cbdt v up" style="font-size:24px">ABCD</span>
<span class="sbix v" style="font-size:30px">ABC</span>
<span class="gray v" style="font-size:16px">ABC</span>
</body>
</html>
"""


REPO_ROOT = Path(__file__).resolve().parent.parent


def output_path(arg: str) -> Path:
    """输出只允许写到仓库内的 .html 文件（语料目录等），拒绝 `..` 或绝对路径逃出仓库。"""
    out = (Path.cwd() / arg).resolve()
    if out.suffix != ".html" or not out.is_relative_to(REPO_ROOT):
        sys.exit(f"输出必须是仓库 {REPO_ROOT} 内的 .html 文件：{arg}")
    return out


def main():
    if len(sys.argv) != 2:
        sys.exit("用法：python tools/bitmap_glyph_fonts.py <仓库内的输出 HTML>")
    out = output_path(sys.argv[1])
    html = PAGE.format(cbdt=data_url(cbdt_font()), sbix=data_url(sbix_font()), gray=data_url(gray_font()))
    out.write_text(html, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
