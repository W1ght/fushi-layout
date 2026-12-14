# 绘制帧 fl-display/2

`fl_engine::pipeline::render_frame` 一次返回旧版布局输出、这一帧使用的字体注册表和版本化的 `Frame`。调用方传入解析后的 DOM、基准目录、原有 `RenderOptions` 和书写方向、主题、缩放参数 `Axes`。无须绘制资源时可以用 `pipeline::render` 或旧版 `render_html` / `render_file`。对照用的 `fl-tree/1` 没有变更。

```sh
cargo run -p fl_engine -- conformance/corpus/smoke/japanese/neutral.html --viewport 390x844 --dpr 3 --font-size 20 --line-height 1.5 --theme dark --writing-mode vertical-rl --out target/page.json --frame-out target/frame.json --png-out target/page.png
```

## 资源与坐标

- `schema` 必须为 `fl-display/2`。视口 `viewport` 是 CSS 像素宽高。用 `dpr` 把视口、字形原点和尺寸映射为设备像素，画面裁剪到视口。所有颜色为直通 RGBA8。
- `fonts` 的数组下标是帧内编号。`sha256` 对加载到整形器的字体字节计算，WOFF 容器已解码。`face_index` 是文件内的字体索引，`family` 用于在本次注册表内查找。外部绘制端应以摘要与索引校验实际字体。帧只携带字体标识，跨进程时宿主仍需提供相同的文件。
- 字体条目可带 `variations`（`[{tag, value}]`，可变字体实例的设计坐标，已按轴去重）与 `synthetic_bold`。两者都是 fl-display/2 新增的可选字段，省略时分别为空和 `false`。`variations` 非空时按其中的坐标实例化字体并忽略 `glyph_run.font_weight`，为空时按字重设置 `wght`（fl-display/1 行为）。`synthetic_bold` 为真时与 Skia `SkFont::setEmbolden` 一致：在只施加字号的字形空间里对轮廓描边并填充，描边宽度为字号乘以按字号在 9px 与 36px 之间线性插值的 1/24 至 1/32，前进量不变。字号指 CSS px，不乘 DPR。
- `images` 是内嵌图像资源表。相同内容复用同一编号。绘制端仅解码支持的内嵌格式，不能因资源引用而主动访问外网或文件系统。
- 帧与引擎的字素矩形来自同一次布局。最终位置已包含匿名块平移、边距折叠、元素定位和变换。无需再根据 DOM 重新排版。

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

字形原点已包含字距、字重选择、合成倾斜所依赖的基线以及字形偏移。合成斜体与纵中横的横向压缩进入每个字形的线性变换，合成斜体的切变固定为 Skia 的 1/4，与请求的倾斜角无关。显式禁用样式合成时保留原有字体轮廓。

字体样式匹配按 CSS Fonts 4 §5.2 与 Blink `FontSelectionAlgorithm` 进行：同一族的 `@font-face` 按 `font-stretch`、`font-style`、`font-weight` 描述符范围分组，依次比较宽度、倾斜、字重选出一组，组内仍按 `unicode-range` 逆序分片。整组的字重上限低于 600 而请求达到 600 时请求合成粗体，倾斜上限低于 14 度而请求达到 14 度时请求合成斜体，再由 `font-synthesis` 控制。可变字体按请求和描述符映射 `wght`、`wdth`、`slnt` 与 `ital`（只有 `italic` 关键字取 1），描述符为 `auto` 或省略时改用字体自身的轴范围，此时轴能覆盖请求就不再合成。随后依次追加 `font-variation-settings`，未显式给出 `opsz` 时由 `font-optical-sizing: auto` 取 CSS 字号。文件本身已是粗体或斜体时不再合成。实现见 `crates/fl_engine/src/font_match.rs`。行尾断字使用测量时选中的字体和字符，只有实际断行时才生成可见字形。

阴影和渐变复用图片资源表。Windows 原生端可直接处理受限的圆角线性渐变和装饰线图案，避免透明边缘经过两次预乘和舍入。其他渐变与模糊阴影在需要帧时才栅格化。先在设备坐标中计算位置与覆盖，再沿整数设备像素切片，以免接缝重置颜色停止点、抖动相位或阴影模糊。单资源和整帧预算仍单独检查。横排装饰以字形轮廓和装饰带的交点判断避让。Windows 原生端在一帧内复用波浪线蒙版，通用绘制端保留独立的静态图元。

横排文字在行内保留整形精度，按实际行框与基线分量完成定位。双向文字以视觉段确定起点和绘制顺序，注释和脱流元素不会打断连续文字的笔尖。普通定位盒、负层级、透明组和变换盒依层叠顺序绘制，裁剪边界内的定位后代保留局部裁剪。滚动合成层可独立使用灰阶抗锯齿。

## 验证边界

命令行默认使用 tiny-skia 和整形时的字形轮廓。可选的 Windows Skia 端通过本机字体栅格器绘制相同字形，两者均独立于浏览器。与 Chromium 的图片对照按 [L2](conformance.md) 执行。L3 始终用同一绘制端对 WPT 的两页作直接比较。CPU 结果不能代替 Flutter / Impeller 的最终截图。

尚未覆盖完整的层叠上下文、所有变换、彩色字体图层、复杂 SVG 和所有渐变语法。字体样式匹配尚未覆盖 `@font-face` 的 `font-variation-settings` 描述符、`local()` 源与 `font` 简写。旧版 `--display-list-out` 仍输出简化命令，不描述新图层与资源。
