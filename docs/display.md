# 绘制帧 fl-display/2

`fl_engine::pipeline::render_frame` 一次返回旧版布局输出、这一帧使用的字体注册表和版本化的 `Frame`。调用方传入解析后的 DOM、基准目录、原有 `RenderOptions` 和书写方向、主题、缩放参数 `Axes`。无须绘制资源时可以用 `pipeline::render` 或旧版 `render_html` / `render_file`。对照用的 `fl-tree/1` 没有变更。

```sh
cargo run -p fl_engine -- conformance/corpus/smoke/japanese/neutral.html --viewport 390x844 --dpr 3 --font-size 20 --line-height 1.5 --theme dark --writing-mode vertical-rl --out target/page.json --frame-out target/frame.json --png-out target/page.png
```

## 资源与坐标

- `schema` 必须为 `fl-display/2`。视口 `viewport` 是 CSS 像素宽高。用 `dpr` 把视口、字形原点和尺寸映射为设备像素，画面裁剪到视口。所有颜色为直通 RGBA8。
- `fonts` 的数组下标是帧内编号。`sha256` 对加载到整形器的字体字节计算，WOFF 容器已解码。`face_index` 是文件内的字体索引，`family` 用于在本次注册表内查找。外部绘制端应以摘要与索引校验实际字体，按字重设置变体轴。帧只携带字体标识，跨进程时宿主仍需提供相同的文件。
- `images` 是内嵌图像资源表。相同内容复用同一编号。绘制端仅解码支持的内嵌格式，不能因资源引用而主动访问外网或文件系统。
- 帧与引擎的字素矩形来自同一次布局。最终位置已包含匿名块平移、边距折叠、元素定位和变换。无需再根据 DOM 重新排版。

## 顺序与嵌套

按 `commands` 顺序绘制。下标越界、非法资源、协议版本不符、图层栈不平衡都属于错误。

| 操作 | 语义 |
|---|---|
| `push` | 新透明图层，可带裁剪矩形、圆角与整体透明度。嵌套图层按后进先出合并。 |
| `pop` | 结束最近一次 `push` / `push_shadow` / `push_path` / `push_effect` 打开的图层，按该图层的方式合成，再覆盖到父层。`push` 层应用裁剪与透明度。 |
| `push_shadow` | 新透明图层，带 `shadows` 投影列表。每个投影有 `offset=[dx,dy]`、`blur` 与直通 RGBA8 `color`，偏移与模糊半径为 CSS px。出栈时按 Blink 文字投影滤镜合成，详见下文。 |
| `push_path` | 新透明图层，带 `fill_rule`（`nonzero` / `evenodd`）与 `path` 路径。出栈时用抗锯齿路径蒙版裁剪图层，再覆盖到父层。 |
| `push_effect` | 新透明图层，带 `opacity`、混合模式 `blend`、滤镜链 `filter`、背景滤镜链 `backdrop` 与可选的圆角矩形 `clip`。入栈时若 `backdrop` 非空，读取父层当前像素，对 `clip` 的整数外包区域运行背景滤镜，再按 `clip` 裁剪画入本层底部。出栈时对整层运行 `filter`，乘 `opacity`，按 `blend` 合成到父层。详见下文。 |
| `box` | 绘制背景、装饰线或四边边框。`widths` 为空时填充，非空时依次表示上、右、下、左。半径按左上、右上、右下、左下排列，每角为水平、垂直半径。 |
| `glyph_run` | 使用给定 `font`、`font_size`、`font_weight` 和字形编号。每个字形原点是绝对坐标。将字体轮廓换算为 y 向下的 CSS 坐标，再按 `linear=[a,b,c,d]` 计算相对原点的 `(a*x+c*y,b*x+d*y)`。前进量仅供检查，不能二次累加。 |
| `image` | 将 `resource` 对应图像绘制在内容矩形，按内嵌格式解析固有比例。 |

## 投影图层与路径裁剪

`push_shadow` 用于 `text-shadow`。引擎为每个带投影的字形段和装饰线各开一个图层，与 Blink 逐个文字片段开滤镜层的做法相同。出栈时按 Skia 投影滤镜图合成：

1. 取图层的 A 通道，以 σ = `blur` / 2 × `dpr` 做高斯模糊。σ 的换算即 Blink `BlurRadiusToStdDev`。模糊核按 SkBlurEngine 的 CPU 实现（`crates/fl_blur` 的 `image` 模块）：窗口按 f32 计算 `floor(σ·3·√(2π)/4 + 0.5)`，小于 255 时用三次盒式合成的 ThreeBoxApproxPass，否则用两次盒式的 TentPass；Chromium 定义了 `SK_AVOID_SLOW_RASTER_PIPELINE_BLURS`，σ < 2 也不走浮点高斯核。先横向后纵向，中间结果量化为 8 位，窗口为 1 时不模糊。`box-shadow` 不走这里，而是 `fl_blur::mask` 的 SkMaskBlurFilter / SkBlurMask::BlurRect（阈值与取整都不同）。
2. 用投影色做 SrcIn 着色，即预乘颜色乘以覆盖率。
3. 平移 `offset` × `dpr` 设备像素。整数部分直接移位，小数部分按双线性重采样。
4. 从列表末尾开始依次 source-over 合成各投影，所以第一个投影在最上层。最后覆盖图层本身。

两个绘制端共用 `fl_engine::frame::drop_shadow` 的整数实现，不经平台 SIMD 或平台超越函数，逐字节一致。Windows 端的投影图层是没有 LCD 像素排列的透明表面，层内文字使用灰阶抗锯齿。

`push_path` 用于 `clip-path` 的 `polygon()` 和 `path()`。路径坐标是视口中的绝对 CSS px，动词有 `move`、`line`、`quad`、`cubic` 和 `close`。SVG 圆弧和相对命令已经由引擎展开。`inset()`、`circle()`、`ellipse()` 和只写参照盒的写法都用普通 `push` 的圆角矩形裁剪表示。椭圆就是四角半径等于两个半轴的圆角矩形。

## 效果图层

`push_effect` 用于 CSS `filter`、`backdrop-filter`、`mix-blend-mode` 与 `isolation`。Blink 把这些属性放在同一个效果节点里，顺序是滤镜、`clip-path`、透明度、混合模式。引擎因此最多开两层：外层带 `opacity`、`blend`、`backdrop` 与边框盒 `clip`，位于 `push_path` 之外；内层只带 `filter`，位于 `push_path` 之内。

`filter` 和 `backdrop` 都是滤镜函数数组，每项用 `fn` 区分：

| `fn` | 字段 | 语义 |
|---|---|---|
| `matrix` | `values`：20 个数 | 行主序 4×5 颜色矩阵，作用于 sRGB 非预乘分量，第五列单位为 0..1。按 SkColorFilters::Matrix 去预乘、乘矩阵、钳到 [0, 1]、预乘，再乘 255 取最近整数（平局取偶）。CSS 的 `brightness()`、`contrast()`、`grayscale()`、`hue-rotate()`、`invert()`、`opacity()`、`saturate()`、`sepia()` 都转成矩阵。 |
| `blur` | `std_dev=[sx,sy]` | 两轴标准差，CSS px，乘 `dpr` 后用与 `push_shadow` 相同的 SkBlurEngine 整数滑窗模糊四个预乘通道。`filter` 中区域外按透明处理，`backdrop` 中按镜像延拓边缘。 |
| `drop_shadow` | `shadow`：同 `push_shadow` 的单个投影 | `drop-shadow()`。σ = `blur` / 2，按投影图层的步骤合成到原图之下。 |
| `svg` | `resource`、`origin=[x,y]` | `url(#id)` 引用的 SVG `<filter>`。`resource` 指向 `images` 里只含该滤镜的 SVG 文档，滤镜作用在原点处、大小等于边框盒的矩形上。绘制端用变换 `scale(dpr)` 加平移 `origin × dpr` 对整幅图层运行 resvg 的滤镜图。 |

`blend` 取 Compositing 1 的关键字，如 `normal`、`multiply`、`color-dodge`、`plus-lighter`。tiny-skia 端用同名 `BlendMode` 合成，它移植自 Skia 光栅流水线。Windows 端直接用 SkBlendMode。滤镜运算在两端共用 `fl_engine::frame::effect`。Windows 端读回图层像素后计算，再画回画布。

`url()` 指向不存在的对象或非 `<filter>` 元素时，整条滤镜链为空，但元素仍建立层叠上下文。

### 从 fl-display/1 迁移

- `schema` 从 `fl-display/1` 改为 `fl-display/2`，旧版绘制端看到新版本号就应报错，不能忽略未知命令。
- 新增 `push_shadow`、`push_path` 和 `push_effect` 三种入栈命令。它们和 `push` 共用同一个图层栈，都由 `pop` 结束。绘制端需要记录每层的种类，才能在出栈时选择合成方式。
- 原有命令的字段与语义没有变化。不含投影、路径裁剪和效果属性的页面，除版本号外与 fl-display/1 帧逐字节相同。
- 旧版 `--display-list-out` 不输出投影、路径裁剪和效果图层。

## 字形与生成资源

字形原点已包含字距、字重选择、合成倾斜所依赖的基线以及字形偏移。合成斜体与纵中横的横向压缩进入每个字形的线性变换。显式禁用样式合成时保留原有字体轮廓。行尾断字使用测量时选中的字体和字符，只有实际断行时才生成可见字形。

阴影和渐变复用图片资源表。Windows 原生端可直接处理受限的圆角线性渐变和装饰线图案，避免透明边缘经过两次预乘和舍入。其他渐变与模糊阴影在需要帧时才栅格化。先在设备坐标中计算位置与覆盖，再沿整数设备像素切片，以免接缝重置颜色停止点、抖动相位或阴影模糊。单资源和整帧预算仍单独检查。横排装饰以字形轮廓和装饰带的交点判断避让。Windows 原生端在一帧内复用波浪线蒙版，通用绘制端保留独立的静态图元。

横排文字在行内保留整形精度，按实际行框与基线分量完成定位。双向文字以视觉段确定起点和绘制顺序，注释和脱流元素不会打断连续文字的笔尖。普通定位盒、负层级、透明组和变换盒依层叠顺序绘制，裁剪边界内的定位后代保留局部裁剪。滚动合成层可独立使用灰阶抗锯齿。

## 验证边界

命令行默认使用 tiny-skia 和整形时的字形轮廓。可选的 Windows Skia 端通过本机字体栅格器绘制相同字形，两者均独立于浏览器。与 Chromium 的图片对照按 [L2](conformance.md) 执行。L3 始终用同一绘制端对 WPT 的两页作直接比较。CPU 结果不能代替 Flutter / Impeller 的最终截图。

`clip-path` 的 `url()` 引用、变换文字的投影偏移随变换旋转，以及行内框的 clip-path 尚未覆盖。效果图层尚未覆盖：变换盒上 `url()` 滤镜的坐标随变换旋转、`backdrop-filter` 的 Backdrop Root 只取最近一层父图层、`filter` 对视口外内容的取样。也尚未覆盖完整的层叠上下文、所有变换、彩色字体图层、复杂 SVG、所有渐变语法和完整的字体样式匹配。旧版 `--display-list-out` 仍输出简化命令，不描述新图层与资源。
