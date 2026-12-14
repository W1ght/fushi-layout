# 绘制帧 fl-display/2

`fl_engine::pipeline::render_frame` 一次返回旧版布局输出、这一帧使用的字体注册表和版本化的 `Frame`。调用方传入解析后的 DOM、基准目录、原有 `RenderOptions` 和书写方向、主题、缩放参数 `Axes`。无须绘制资源时可以用 `pipeline::render` 或旧版 `render_html` / `render_file`。对照用的 `fl-tree/1` 没有变更。

```sh
cargo run -p fl_engine -- conformance/corpus/smoke/japanese/neutral.html --viewport 390x844 --dpr 3 --font-size 20 --line-height 1.5 --theme dark --writing-mode vertical-rl --out target/page.json --frame-out target/frame.json --png-out target/page.png
```

## 资源与坐标

- `schema` 为 `fl-display/2`。第 2 版只在第 1 版上增加 `image_rect` 与 `image_pattern` 两种命令，绘制端同时接受 `fl-display/1` 的旧帧。视口 `viewport` 是 CSS 像素宽高。用 `dpr` 把视口、字形原点和尺寸映射为设备像素，画面裁剪到视口。所有颜色为直通 RGBA8。
- `fonts` 的数组下标是帧内编号。`sha256` 对加载到整形器的字体字节计算，WOFF 容器已解码。`face_index` 是文件内的字体索引，`family` 用于在本次注册表内查找。外部绘制端应以摘要与索引校验实际字体，按字重设置变体轴。帧只携带字体标识，跨进程时宿主仍需提供相同的文件。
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
| `image_rect` | 第 2 版。把图像的 `source` 部分（图像自然坐标；缺省为整幅）画到 `rect`，按 `interpolation` 采样。不做抗锯齿，像素中心落在 `rect` 内才绘制，对应 Skia 的 `drawImageRect` 快速源矩形约束。 |
| `image_pattern` | 第 2 版。以 `tile` 为一块（其位置决定平铺相位）向两个方向重复，块之间留 `gap`（缺省为 0），结果裁剪到 `area`。给出 `source` 时先截出该部分的整数像素子图，再整块平铺，块边缘只在子图内回绕。 |

## 图像格式与采样

- 内嵌位图按文件签名识别：PNG、GIF（第一帧）、基线 / 扩展顺序 / 渐进式 JPEG 与 WebP（有损 VP8、无损 VP8L、alpha、动画取第一帧），与 MIME 无关；SVG 按 `image/svg+xml` 识别。JPEG 的整数 IDCT、2:1 三角形上采样、YCbCr 定点转换与渐进式的块平滑（`do_block_smoothing`）逐位对应 libjpeg-turbo 默认路径；WebP 对应 Chromium 所用 libwebp 的默认解码（fancy upsampling）。图像的自然坐标：位图为像素，SVG 为根元素的 `width` / `height`（缺失时依次取 `viewBox` 与 300×150）。
- `interpolation` 取 `default`（缺省，对应 `image-rendering: auto`）、`low`（`-webkit-optimize-contrast`）或 `none`（`pixelated` 与 `crisp-edges`）。两个绘制端用同一规则换算实际采样（`images::sampling::plan`），对应 Chromium 软件光栅的 cc `SoftwareImageDecodeCache`：`none` 用原图最近邻；自然尺寸绘制（整数平移）退化为最近邻；其余（含放大与 `low`）一律双线性——缩小时先按 `MipMapUtil::GetLevelForSize` 选层（目标尺寸四舍五入、层尺寸向上取整），把整数源子图以 kMedium（双线性 + 最近 Skia mip 层）`scalePixels` 到该层尺寸，再双线性绘制。
- Windows Skia 端用真实 Skia `scalePixels` 生成同一预缩放图并交给 Skia 采样，采样选项与 Chromium 软件光栅相同；可移植端用纯整数与 IEEE 基本运算实现同样的滤镜，跨平台逐字节一致，但不保证与 Skia 光栅管线逐位相同。SVG 先按目标倍率栅格化，再以接近 1:1 的比例采样。

## 字形与生成资源

字形原点已包含字距、字重选择、合成倾斜所依赖的基线以及字形偏移。合成斜体与纵中横的横向压缩进入每个字形的线性变换。显式禁用样式合成时保留原有字体轮廓。行尾断字使用测量时选中的字体和字符，只有实际断行时才生成可见字形。

阴影和渐变复用图片资源表。Windows 原生端可直接处理受限的圆角线性渐变和装饰线图案，避免透明边缘经过两次预乘和舍入。其他渐变与模糊阴影在需要帧时才栅格化。先在设备坐标中计算位置与覆盖，再沿整数设备像素切片，以免接缝重置颜色停止点、抖动相位或阴影模糊。单资源和整帧预算仍单独检查。横排装饰以字形轮廓和装饰带的交点判断避让。Windows 原生端在一帧内复用波浪线蒙版，通用绘制端保留独立的静态图元。

横排文字在行内保留整形精度，按实际行框与基线分量完成定位。双向文字以视觉段确定起点和绘制顺序，注释和脱流元素不会打断连续文字的笔尖。普通定位盒、负层级、透明组和变换盒依层叠顺序绘制，裁剪边界内的定位后代保留局部裁剪。滚动合成层可独立使用灰阶抗锯齿。

## 验证边界

命令行默认使用 tiny-skia 和整形时的字形轮廓。可选的 Windows Skia 端通过本机字体栅格器绘制相同字形，两者均独立于浏览器。与 Chromium 的图片对照按 [L2](conformance.md) 执行。L3 始终用同一绘制端对 WPT 的两页作直接比较。CPU 结果不能代替 Flutter / Impeller 的最终截图。

尚未覆盖完整的层叠上下文、所有变换、彩色字体图层、复杂 SVG、所有渐变语法和完整的字体样式匹配。旧版 `--display-list-out` 仍输出简化命令，不描述新图层与资源。
