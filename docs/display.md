# 绘制帧 fl-display/2

`fl_engine::pipeline::render_frame` 一次返回旧版布局输出、这一帧使用的字体注册表和版本化的 `Frame`。调用方传入解析后的 DOM、基准目录、原有 `RenderOptions` 和书写方向、主题、缩放参数 `Axes`。无须绘制资源时可以用 `pipeline::render` 或旧版 `render_html` / `render_file`。对照用的 `fl-tree/1` 没有变更。

```sh
cargo run -p fl_engine -- conformance/corpus/smoke/japanese/neutral.html --viewport 390x844 --dpr 3 --font-size 20 --line-height 1.5 --theme dark --writing-mode vertical-rl --out target/page.json --frame-out target/frame.json --png-out target/page.png
```

## 资源与坐标

- `schema` 必须为 `fl-display/2`。视口 `viewport` 是 CSS 像素宽高。用 `dpr` 把视口、字形原点和尺寸映射为设备像素，画面裁剪到视口。所有颜色为直通 RGBA8。CSS Color 4 / 5 的颜色（`oklch()`、`lab()`、`color()`、`color-mix()`、相对颜色、`contrast-color()` 等）在引擎内按 Blink 与 skcms 的单精度运算转到 sRGB，不做色域映射，再按 Skia `Sk4f_toL32` 截到 [0, 255]，绘制端不需要再做颜色空间转换。颜色路径里 Blink 调 C 库的 `powf` / `cosf` / `sinf` / `atan2f` 按参考端 glibc 2.43 的实现逐位移植（`crates/fl_engine/src/glibc_mathf.rs`）。
- 纯色的预乘见下节「半透明颜色的预乘」：`box` 与 `glyph_run` 可带可选的 `source`。
- `fonts` 的数组下标是帧内编号。`sha256` 对加载到整形器的字体字节计算，WOFF 容器已解码。`face_index` 是文件内的字体索引，`family` 用于在本次注册表内查找。外部绘制端应以摘要与索引校验实际字体，按字重设置变体轴。帧只携带字体标识，跨进程时宿主仍需提供相同的文件。
- `images` 是内嵌图像资源表。相同内容复用同一编号。绘制端仅解码支持的内嵌格式，不能因资源引用而主动访问外网或文件系统。
- 帧与引擎的字素矩形来自同一次布局。最终位置已包含匿名块平移、边距折叠、元素定位和变换。无需再根据 DOM 重新排版。

## 半透明颜色的预乘（`source`）

Chrome 把 CSS 颜色以单精度直通色（`SkColor4f`，扩展 sRGB）交给 Skia，CPU 栅格化按 `SkBlitter::Choose` 走两条路（Skia `70d936b6`，见 `crates/fl_engine/src/paint_color.rs`）：

| 条件 | 绘制器 | 源色 | src-over 与覆盖率 |
|---|---|---|---|
| 四个分量都在 [0, 1]（`fitsInBytes`），src-over、不抖动 | 旧式 `SkARGB32_Blitter` | 先 `Sk4f_toL32` 量化直通色，再 `SkPreMultiplyColor` 预乘 | 旧式整数混合 |
| 某分量越出 [0, 1] | `SkRasterPipelineBlitter` | 先单精度预乘 `c*a`，常量折叠只 `clamp_01`；三个分量都在 [0, a] 时进低精度（`(p*255+0.5)` 截断），否则进高精度保持浮点 | 低精度：`s + div255_accurate(d*(255-sa))`，覆盖率 `div255(d*(255-c) + v*c)`，`div255 = (v+255)>>8`；高精度：`fma(d, 1-sa, s)`、`fma(v-d, c, d)`，目标按 `u8*(1/255.0f)` 读入，写回 `cvtps` 就近舍入到偶数；不透明时 src-over 降为 src |

色域内的颜色只用 `color`，与 /1 相同。越界的颜色（`lab()` / `oklch()` / `color(display-p3 …)` / `color-mix()` 常见）在 `box` 与 `glyph_run` 上额外带 `source: [r, g, b, a]`：交给 Skia 的直通浮点色，引擎已预先做掉 `clamp_01`（负分量取 0；`c*a > 1` 的分量取一个使 `s*a` 舍入为 1 的值；不透明时截到 1），所以 Skia 自己的 `premul()` 恰好得到 Chrome 折叠后的预乘值。`color` 仍是 `Sk4f_toL32` 的直通值，不认识 `source` 的读取方按 /1 绘制，只差预乘的舍入。

- Windows 原生端把 `source` 交给 `SkPaint::setColor4f`，并压入不透明白色的着色器裁剪强制走光栅流水线（本端画布没有色彩空间，否则 Skia 会因 `cs == nullptr` 跳过越界检查而用旧式绘制器）；白色裁剪的覆盖率在低精度 `div255(x*255)` 与高精度 `x*1.0` 下都原样返回。
- tiny-skia 端只接受 [0, 1] 的颜色、低精度混合用近似 `div255`，因此先用不透明白色把同一图元画到透明画布取覆盖率，再按上表逐像素混合（`paint_color::Source::blend`）。
- 目前背景色（`background-color`）与文字填色带 `source`；边框、装饰线、阴影等仍只有 `color`。

/2 只在 /1 上做了加法：去掉 `source` 字段、把 `schema` 改回 `fl-display/1` 即得到等价的 /1 帧。

## 顺序与嵌套

按 `commands` 顺序绘制。下标越界、非法资源、协议版本不符、图层栈不平衡都属于错误。

| 操作 | 语义 |
|---|---|
| `push` | 新透明图层，可带裁剪矩形、圆角与整体透明度。嵌套图层按后进先出合并。 |
| `pop` | 对当前层的整体结果应用裁剪与透明度，再覆盖到父层。 |
| `box` | 绘制背景、装饰线或四边边框。`widths` 为空时填充，非空时依次表示上、右、下、左。半径按左上、右上、右下、左下排列，每角为水平、垂直半径。 |
| `glyph_run` | 使用给定 `font`、`font_size`、`font_weight` 和字形编号。每个字形原点是绝对坐标。将字体轮廓换算为 y 向下的 CSS 坐标，再按 `linear=[a,b,c,d]` 计算相对原点的 `(a*x+c*y,b*x+d*y)`。前进量仅供检查，不能二次累加。 |
| `image` | 将 `resource` 对应图像绘制在内容矩形，按内嵌格式解析固有比例。 |

## 字形与生成资源

字形原点已包含字距、字重选择、合成倾斜所依赖的基线以及字形偏移。合成斜体与纵中横的横向压缩进入每个字形的线性变换。显式禁用样式合成时保留原有字体轮廓。行尾断字使用测量时选中的字体和字符，只有实际断行时才生成可见字形。

阴影和渐变复用图片资源表。Windows 原生端可直接处理受限的圆角线性渐变和装饰线图案，避免透明边缘经过两次预乘和舍入。其他渐变与模糊阴影在需要帧时才栅格化。先在设备坐标中计算位置与覆盖，再沿整数设备像素切片，以免接缝重置颜色停止点、抖动相位或阴影模糊。单资源和整帧预算仍单独检查。横排装饰以字形轮廓和装饰带的交点判断避让。Windows 原生端在一帧内复用波浪线蒙版，通用绘制端保留独立的静态图元。

横排文字在行内保留整形精度，按实际行框与基线分量完成定位。双向文字以视觉段确定起点和绘制顺序，注释和脱流元素不会打断连续文字的笔尖。普通定位盒、负层级、透明组和变换盒依层叠顺序绘制，裁剪边界内的定位后代保留局部裁剪。滚动合成层可独立使用灰阶抗锯齿。

## 验证边界

命令行默认使用 tiny-skia 和整形时的字形轮廓。可选的 Windows Skia 端通过本机字体栅格器绘制相同字形，两者均独立于浏览器。与 Chromium 的图片对照按 [L2](conformance.md) 执行。L3 始终用同一绘制端对 WPT 的两页作直接比较。CPU 结果不能代替 Flutter / Impeller 的最终截图。

尚未覆盖完整的层叠上下文、所有变换、彩色字体图层、复杂 SVG、所有渐变语法和完整的字体样式匹配。

## 旧版显示列表的废弃

旧版 `--display-list-out`（`LayoutOutput::display_list` 的 JSON）只有矩形、边框、字形和图片引用，没有图层栈、裁剪、透明度和资源表，也不带版本号。它和帧描述同一份绘制结果，补齐图层与资源就等于重做一遍 fl-display，所以不再扩展，按下面的流程废弃。宿主绘制一律使用 fl-display 帧（`--frame-out` / `pipeline::render_frame`），协议版本以集成后的 fl-display 为准。

1. **标记**（本阶段）：命令行用法不再列出该参数，使用时向标准错误输出一次警告，输出内容不变；本文、[引擎说明](../crates/fl_engine/README.md)与[确定性检查](conformance.md#跨平台确定性)同步改写。
2. **迁移**：仓库内调用方改用帧。跨平台确定性检查（`determinism.mjs`）已不再生成和比较 `.dl.json`，只比较 L1 转储、帧与 PNG。仓库外调用方在下一次 fl-display 协议升版前完成迁移。
3. **移除**：下一次 fl-display 协议升版时删除命令行参数与 JSON 输出。`LayoutOutput::display_list` 仍作为引擎内部的测试数据保留，不属于对外协议。
