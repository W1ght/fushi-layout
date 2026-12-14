# 绘制帧 fl-display/1

`fl_engine::pipeline::render_frame` 一次返回旧版布局输出、这一帧使用的字体注册表和版本化的 `Frame`。调用方传入解析后的 DOM、基准目录、原有 `RenderOptions` 和书写方向、主题、缩放参数 `Axes`。无须绘制资源时可以用 `pipeline::render` 或旧版 `render_html` / `render_file`。对照用的 `fl-tree/1` 没有变更。

```sh
cargo run -p fl_engine -- conformance/corpus/smoke/japanese/neutral.html --viewport 390x844 --dpr 3 --font-size 20 --line-height 1.5 --theme dark --writing-mode vertical-rl --out target/page.json --frame-out target/frame.json --png-out target/page.png
```

## 资源与坐标

- `schema` 必须为 `fl-display/1`。视口 `viewport` 是 CSS 像素宽高。用 `dpr` 把视口、字形原点和尺寸映射为设备像素，画面裁剪到视口。所有颜色为直通 RGBA8。
- `fonts` 的数组下标是帧内编号。`sha256` 对加载到整形器的字体字节计算，WOFF 容器已解码。`face_index` 是文件内的字体索引，`family` 用于在本次注册表内查找。外部绘制端应以摘要与索引校验实际字体，按字重设置变体轴。帧只携带字体标识，跨进程时宿主仍需提供相同的文件。
- `images` 是内嵌图像资源表。相同内容复用同一编号。绘制端仅解码支持的内嵌格式，不能因资源引用而主动访问外网或文件系统。
- 帧与引擎的字素矩形来自同一次布局。最终位置已包含匿名块平移、边距折叠、元素定位和变换。无需再根据 DOM 重新排版。

## 顺序与嵌套

按 `commands` 顺序绘制。下标越界、非法资源、协议版本不符、图层栈不平衡都属于错误。

| 操作 | 语义 |
|---|---|
| `push` | 新透明图层，可带裁剪矩形、圆角与整体透明度。嵌套图层按后进先出合并。 |
| `pop` | 对当前层的整体结果应用裁剪与透明度，再覆盖到父层；结束 `push_transform` 分组时恢复进入分组前的坐标系。 |
| `push_transform` | fl-display/2 新增。变换分组，`matrix` 为 3×3 射影矩阵（行主序，作用于 CSS px 列向量 `(x, y, 1)`，结果点为 `(X/W, Y/W)`）。分组内全部命令（含 `push` 的裁剪矩形）使用分组的局部坐标；嵌套分组的矩阵依次相乘。末行为 `(0, 0, 1)` 时是 2D 仿射，与裁剪的仿射 `[a, b, c, d, e, f]` 对应 `[a, c, e, b, d, f, 0, 0, 1]`；3D 变换已按 Blink 的展平规则投影到 z = 0 平面，带透视时末行非零。分组本身不建立透明图层，用 `pop` 结束。可选布尔字段 `layer`（fl-display/2 加法，缺省 `false`、为 `false` 时不写出）表示 Blink 为该元素建立了独立合成层。 |
| `box` | 绘制背景、装饰线或四边边框。`widths` 为空时填充，非空时依次表示上、右、下、左。半径按左上、右上、右下、左下排列，每角为水平、垂直半径。 |
| `glyph_run` | 使用给定 `font`、`font_size`、`font_weight` 和字形编号。每个字形原点是绝对坐标。将字体轮廓换算为 y 向下的 CSS 坐标，再按 `linear=[a,b,c,d]` 计算相对原点的 `(a*x+c*y,b*x+d*y)`。前进量仅供检查，不能二次累加。 |
| `image` | 将 `resource` 对应图像绘制在内容矩形，按内嵌格式解析固有比例。 |

## 字形与生成资源

字形原点已包含字距、字重选择、合成倾斜所依赖的基线以及字形偏移。合成斜体与纵中横的横向压缩进入每个字形的线性变换。显式禁用样式合成时保留原有字体轮廓。行尾断字使用测量时选中的字体和字符，只有实际断行时才生成可见字形。

阴影和渐变复用图片资源表。Windows 原生端可直接处理受限的圆角线性渐变和装饰线图案，避免透明边缘经过两次预乘和舍入。其他渐变与模糊阴影在需要帧时才栅格化。先在设备坐标中计算位置与覆盖，再沿整数设备像素切片，以免接缝重置颜色停止点、抖动相位或阴影模糊。单资源和整帧预算仍单独检查。横排装饰以字形轮廓和装饰带的交点判断避让。Windows 原生端在一帧内复用波浪线蒙版，通用绘制端保留独立的静态图元。

横排文字在行内保留整形精度，按实际行框与基线分量完成定位。双向文字以视觉段确定起点和绘制顺序，注释和脱流元素不会打断连续文字的笔尖。普通定位盒、负层级、透明组和变换盒依层叠顺序绘制，裁剪边界内的定位后代保留局部裁剪。

## 变换

CSS Transforms 1/2 的全部变换函数（含 `skew`、`matrix`、`matrix3d`、3D 旋转与 `perspective()`）、独立属性 `translate` / `rotate` / `scale`、`transform-origin`（含 z）、`transform-box`、`perspective`、`perspective-origin`、`transform-style` 与 `backface-visibility` 都由引擎求出 4×4 矩阵。只含 2D 平移与缩放的变换直接改写命令坐标；其余变换把元素的整棵子树放进 `push_transform` 分组，子树在变换前的局部坐标中绘制，溢出裁剪随分组一起变换，祖先裁剪作用在变换后的内容上。

累积矩阵遵循 Blink 的展平规则：父元素的 `transform-style` 用值不是 `preserve-3d`（含被 `overflow`、`opacity`、滤镜强制为 `flat` 的情形）时，继承的矩阵在进入子元素前展平到 z = 0 平面；容器的 `perspective` 围绕 `perspective-origin` 作用于子元素。`backface-visibility: hidden` 按 3D 上下文中的累积矩阵判断背面，背面朝向观察者或矩阵不可逆时整组不绘制。同一 3D 上下文中的平面按树序绘制，不做 cc 的深度排序与平面切分。

L1（getBoundingClientRect）记录变换后四边形的包围盒；跨过投影中心的平面先在齐次空间裁到 w > 0 一侧再求包围盒。命中测试使用 `LayoutOutput::hit_map`，按绘制顺序取最上层、并按变换后的实际形状与各级祖先裁剪判断，而不是 L1 的轴对齐包围盒。

绘制方式按 Blink / cc 的分层决定，两个绘制端一致：

- 没有合成层的仿射分组（2D 旋转、斜切、`matrix()`、独立属性，以及外面套 `opacity`、裁剪的情形）与 Blink 一样把矩阵并入所属图层的画布，路径、边框、字形轮廓与图片按变换后的几何直接光栅化，不经重采样。通用 CPU 端在只含正缩放与平移时改写命令坐标，沿用无变换时的精确面积路径；含旋转、斜切、翻转时把矩阵交给 tiny-skia 的 `fill_path` / `fill_rect`。分组内的 `push` 仍是设备空间图层，裁剪轮廓随矩阵变换。
- 字形在旋转、斜切矩阵下按 Skia 的规则栅格化：不做 hinting（`SkScalerContext_FreeType` 对非轴对齐矩阵关闭 hinting），设备原点在两个轴上都量化到四分之一像素相位（`computeAxisAlignmentForHText` 为 `kNone`）；字形在设备上任一方向超过 256 px 时 Skia 改画路径，不量化相位。
- 图片在变换下用双线性采样、开启边缘抗锯齿：原尺寸绘制时 Blink 的 `ComputeInterpolationQuality` 给出 `kInterpolationNone`，随后提升为 `kInterpolationLow`。缩放的图片先按设备缩放栅格化到目标尺寸再映射。
- `layer` 为真（Blink 的直接合成原因：`k3DTransform`、`k3DTranslate`、`k3DRotate`、`k3DScale`、`kTransform3DSceneLeaf`、`kPerspectiveWith3DDescendants`、`kPreserve3DWith3DDescendants`）或矩阵带透视时，内容先在局部坐标按 cc 的理想栅格比例（屏幕矩阵 2D 部分两列长度的较大者，带透视时取 DPR）栅格化到透明层，再按屏幕矩阵逆映射：纹理双线性采样并夹取到边缘，层四边形的边缘按像素中心到各边的距离做解析抗锯齿。Windows Skia 端的层内容由 Skia 栅格化（像素排列未知，文字退回灰阶），采样与合成共用同一实现。
- 2D 变换、`opacity` 都不是直接合成原因。`will-change` 与动画、`translateZ(0)` 这类「平凡 3D」函数（计算值与 2D 写法无法区分）尚未建模。

滚动合成层可独立使用灰阶抗锯齿。

## 验证边界

命令行默认使用 tiny-skia 和整形时的字形轮廓。可选的 Windows Skia 端通过本机字体栅格器绘制相同字形，两者均独立于浏览器。与 Chromium 的图片对照按 [L2](conformance.md) 执行。L3 始终用同一绘制端对 WPT 的两页作直接比较。CPU 结果不能代替 Flutter / Impeller 的最终截图。

尚未覆盖完整的层叠上下文、3D 上下文内的深度排序、彩色字体图层、复杂 SVG、所有渐变语法和完整的字体样式匹配。旧版 `--display-list-out` 仍输出简化命令，不描述新图层与资源。
