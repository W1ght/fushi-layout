# resvg 内置副本的补丁说明

- 上游：crates.io `resvg` 0.45.1（原包 SHA-256 `a8928798c0a55e03c9ca6c4c6846f76377427d2c1e1f7e6de3c06ae57942df43`；发布提交 linebender/resvg@`1b6c2fddbcbeffa8135df4323b02aaae84890907`，见 `.cargo_vcs_info.json`）。
- 许可证：Apache-2.0 OR MIT（`LICENSE-APACHE`、`LICENSE-MIT`），许可证文件随源码原样保留；补丁新增的文件随所在 crate 的许可证发布，例外是 P4 的 `src/filter/skia_color.rs`：它移植自 Skia，保留 Skia 的 BSD-3-Clause 声明（全文见仓库 `crates/fl_blur/LICENSE-SKIA`，登记在仓库根 `THIRD_PARTY_NOTICES`）。
- 与原包的差异全部登记在 `third_party/patches/resvg.patch`（`git diff --no-index` 生成），`node third_party/check_vendor.mjs` 校验「原包 + 补丁 = 内置副本」、补丁里每个文件都在本文点名、编译源码里没有平台 libm 与架构相关调用；CI 的 `rust` job 运行它。改了内置源码后用 `node third_party/check_vendor.mjs --write resvg` 重新生成补丁，并在下面登记。
- 由仓库根 `Cargo.toml` 的 `[patch.crates-io]` 引入，不是工作区成员（`exclude`），不跑本仓的 fmt / clippy。

## P1 滤镜里的超越函数与整数次幂改走 `libm`

`src/det_math.rs`（新增）定义 crate 内部的 `DetMath` trait，给 `f32` / `f64` 提供 `det_sin`、`det_cos`、`det_tan`、`det_asin`、`det_acos`、`det_atan`、`det_atan2`、`det_sin_cos`、`det_sinh` 等双曲函数、`det_exp`、`det_exp2`、`det_exp_m1`、`det_ln`、`det_ln_1p`、`det_log`、`det_log2`、`det_log10`、`det_powf`、`det_cbrt`、`det_hypot`（实现都是纯 Rust 的 `libm` crate 0.2.16）、`det_powi`（与 compiler-rt `__powidf2` / `__powisf2` 相同的二进制幂，只用乘法与一次倒数）和 `det_mul_add`（`libm::fma` / `fmaf`）。`src/lib.rs` 声明 `mod det_math;`，`Cargo.toml` 加必选依赖 `libm = "0.2.16"`。各调用点把标准库方法 `x.sin()` 改写为 `x.det_sin()`，并在文件头 `use crate::det_math::DetMath;`；除此之外不改任何算法与常量。

原因：标准库的这些方法调用平台 C 库（glibc / MSVC CRT / Apple libm / Android bionic），末位结果可能不同；`powi` 由 LLVM 展开或调 compiler-rt，`mul_add` 在没有 FMA 指令的目标上调平台 `fma`。同一输入因此可能在不同平台产出不同的几何或像素（fushi-layout 要求 L1 转储、显示列表与 `fl-display/1` 帧跨平台逐字节相同，见仓库 `docs/conformance.md`「跨平台确定性」）。`sqrt`、`floor`、`round`、`abs`、四则运算由 IEEE 754 规定为正确舍入，保持不变。

影响面（都进入 `fl-display/1` 帧里的 SVG 图片像素）：`src/filter/color_matrix.rs` 的 `hueRotate`（`cos`、`sin`）、`src/filter/component_transfer.rs` 的 `gamma` 传递函数（`powf`）、`src/filter/lighting.rs` 的镜面指数、远光源方位角与聚光灯锥角（`powf`、`sin`、`cos`）、`src/filter/iir_blur.rs` 的 IIR 高斯模糊系数（`powi`）。P3 之后 IIR 模糊整个删去，这一处随之不复存在。

涉及文件：`Cargo.toml`、`src/lib.rs`、`src/det_math.rs`、`src/filter/color_matrix.rs`、`src/filter/component_transfer.rs`、`src/filter/iir_blur.rs`、`src/filter/lighting.rs`。

## P2 公开滤镜入口 `apply_filter`

`src/lib.rs` 增加 `pub use filter::apply as apply_filter;`，除此之外不改任何算法。

原因：CSS `filter: url(#id)` 可以引用 HTML 文档里内联 SVG 的 `<filter>`，作用对象是已经栅格化的元素图层，而不是 SVG 图形。fushi-layout 的 `push_effect` 图层（`crates/fl_engine/src/effect.rs`）用 usvg 解析只含该滤镜的文档，再对图层像素调用同一套滤镜图，使 SVG 图片、内联 SVG 与 CSS 引用三处滤镜共用一份实现。

涉及文件：`src/lib.rs`。

## P3 feGaussianBlur / feDropShadow 改用 fl_blur 的 SkBlurEngine 模糊核

`src/filter/mod.rs`：`apply_blur` 与 `apply_drop_shadow` 的模糊改调新增的 `blur_pixmap`，它把预乘 RGBA8 的滤镜区域交给仓库工作区 crate `fl_blur`（`crates/fl_blur`）的 `fl_blur::image::blur`；`resolve_std_dev` 只把 `stdDeviation` 换算到设备像素，返回 `(f32, f32)`，删去「σ < 0.05 归零」与「σ ≥ 2 用盒式、否则 IIR」的切换（两轴都为 0 时仍按规范返回输入）。删去不再使用的 `src/filter/box_blur.rs`（5 次逐次取整的盒式近似）与 `src/filter/iir_blur.rs`（IIR 递归高斯）及其 `mod` 声明。`Cargo.toml` 加依赖 `fl_blur`（`path = "../../crates/fl_blur"`）。

原因：Blink 的 `FEGaussianBlur` / `FEDropShadow` 生成 `SkImageFilters::Blur` / `DropShadow`（decal 边缘），CPU 上由 SkBlurEngine 的 `Raster8888BlurAlgorithm` 执行：Chromium 定义了 `SK_AVOID_SLOW_RASTER_PIPELINE_BLURS`，任何 σ 都用三次盒式合成一趟的 `ThreeBoxApproxPass`（窗口 `BoxBlurWindow(σ)` 按 f32 计算，为 1 时该轴恒等），累加和预置半个除数、乘 32 位定点倒数取整，两趟之间量化为 8 位。resvg 原来的 IIR 与 5 次盒式在阈值、窗口和取整上都不同。改用 fl_blur 后，`<img>` 引用的 SVG、内联 SVG 与 CSS `filter: url(#id)` 三条路径的 SVG 模糊，与 CSS `blur()` / `drop-shadow()` / `text-shadow` 共用同一份实现、逐位一致。滤镜区域外按透明处理，正是 decal。

涉及文件：`Cargo.toml`、`src/filter/mod.rs`、`src/filter/box_blur.rs`、`src/filter/iir_blur.rs`。

## P4 linearRGB / sRGB 转换按 Skia 的 SkColorSpaceXformColorFilter 逐像素计算

`src/filter/skia_color.rs`（新增）移植 Skia（`chrome/m158`）光栅流水线的 `load_8888` → `unpremul` → `parametric` → `premul` → `store_8888` 各阶段与 skcms 的 `skcms_TransferFunction_invert` / `powf_` 近似；`src/filter/mod.rs` 的 `into_srgb` / `into_linear_rgb` 改为直接在预乘像素上调用它，删去原来的两张 256 项查找表（`SRGB_TO_LINEAR_RGB_TABLE`、`LINEAR_RGB_TO_SRGB_TABLE`，按精确的 sRGB 公式离线算出）以及「整数去预乘 → 查表 → 整数预乘」的流程；`demultiply_alpha` / `multiply_alpha` 仍供其他图元使用。

原因：Blink 对滤镜输入做 `color-interpolation-filters` 转换时用 `SkColorFilters::SRGBToLinearGamma()` / `LinearToSRGBGamma()`（`interpolation_space.cc` → `cc::ColorFilter`），即 `SkColorSpaceXformColorFilter`：在 f32 里去预乘，按 skcms 的 sRGB 参数化传递函数（sRGB → 线性用 `{2.4, 1/1.055, 0.055/1.055, 1/12.92, 0.04045, 0, 0}`；线性 → sRGB 用 `skcms_TransferFunction_invert` 在运行时求出的逆函数）经 `approx_powf`（`approx_log2` / `approx_pow2` 多项式近似）计算，再预乘、按向最近偶数取整写回 8 位。去预乘、传递函数、预乘全在浮点里完成，半透明像素的结果与「整数去预乘 + 查表」不同，查表也无法表达对 alpha 的依赖，所以按 Skia 的公式逐像素生成。流水线的 `mad` / `nmad` 按 x86-64 运行时分派的 HSW 阶段（以及 ARM64 NEON）取融合乘加，用 `libm::fmaf`；`round` 用 `libm::rintf`；skcms 本体按基线指令集编译，逆函数推导不合并乘加。全部走纯 Rust 的 libm，跨平台逐字节一致。

涉及文件：`src/filter/mod.rs`、`src/filter/skia_color.rs`。

## P5 圆与椭圆在设备坐标里按 Skia `addOval` 填充

`src/path.rs` 的 `fill_path`：`usvg::Path::oval()`（usvg P2）有值且变换没有旋转 / 斜切（`kx == ky == 0`）时，把椭圆的外接矩形映射到设备坐标，用 `PathBuilder::from_oval`（与 Skia `SkPath::addOval` 同构：四段权重 √2/2 的圆锥曲线，按 `SkAutoConicToQuads` 容差 0.25 拆成二次曲线）重建轮廓，着色器先带上原变换（`Shader::transform`，与 tiny-skia `fill_path` 内部对非单位变换的处理相同），再以单位变换填充。其余情况仍填充 usvg 给出的用户坐标路径。

原因与依据：Skia 先把路径映射到设备坐标再拆圆锥曲线，容差以设备像素计；对轴对齐的仿射变换，映射后的圆锥曲线正是设备坐标里同一椭圆的 `addOval`。CfT 158 实测：64×64 SVG 里半径 30 的圆作 shape-outside（阈值 0.2），Chrome 第 17 行最右像素为第 57 列，三次曲线近似取到第 58 列（回归用例 `shape-outside-gradient-image.html`）。描边不变。

涉及文件：`src/path.rs`。
