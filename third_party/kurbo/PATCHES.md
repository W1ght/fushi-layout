# kurbo 内置副本的补丁说明

- 上游：crates.io `kurbo` 0.11.3（原包 SHA-256 `c62026ae44756f8a599ba21140f350303d4f08dcdcc71b5ad9c9bb8128c13c62`；发布提交 linebender/kurbo@`ce236de377babb81d8d545a8ed415b44b4a151fb`，见 `.cargo_vcs_info.json`）。
- 许可证：Apache-2.0 OR MIT（`LICENSE-APACHE`、`LICENSE-MIT`），许可证文件随源码原样保留；补丁新增的文件随所在 crate 的许可证发布。
- 与原包的差异全部登记在 `third_party/patches/kurbo.patch`（`git diff --no-index` 生成），`node third_party/check_vendor.mjs` 校验「原包 + 补丁 = 内置副本」、补丁里每个文件都在本文点名、编译源码里没有平台 libm 与架构相关调用；CI 的 `rust` job 运行它。改了内置源码后用 `node third_party/check_vendor.mjs --write kurbo` 重新生成补丁，并在下面登记。
- 由仓库根 `Cargo.toml` 的 `[patch.crates-io]` 引入，不是工作区成员（`exclude`），不跑本仓的 fmt / clippy。

## P1 超越函数、整数次幂与乘加改走 `libm`

`src/det_math.rs`（新增）定义 crate 内部的 `DetMath` trait，给 `f32` / `f64` 提供 `det_sin`、`det_cos`、`det_tan`、`det_asin`、`det_acos`、`det_atan`、`det_atan2`、`det_sin_cos`、`det_sinh` 等双曲函数、`det_exp`、`det_exp2`、`det_exp_m1`、`det_ln`、`det_ln_1p`、`det_log`、`det_log2`、`det_log10`、`det_powf`、`det_cbrt`、`det_hypot`（实现都是纯 Rust 的 `libm` crate 0.2.16）、`det_powi`（与 compiler-rt `__powidf2` / `__powisf2` 相同的二进制幂，只用乘法与一次倒数）和 `det_mul_add`（`libm::fma` / `fmaf`）。`src/lib.rs` 声明 `mod det_math;`，`Cargo.toml` 加必选依赖 `libm = "0.2.16"`。各调用点把标准库方法 `x.sin()` 改写为 `x.det_sin()`，并在文件头 `use crate::det_math::DetMath;`；除此之外不改任何算法与常量。

原因：标准库的这些方法调用平台 C 库（glibc / MSVC CRT / Apple libm / Android bionic），末位结果可能不同；`powi` 由 LLVM 展开或调 compiler-rt，`mul_add` 在没有 FMA 指令的目标上调平台 `fma`。同一输入因此可能在不同平台产出不同的几何或像素（fushi-layout 要求 L1 转储、显示列表与 `fl-display/1` 帧跨平台逐字节相同，见仓库 `docs/conformance.md`「跨平台确定性」）。`sqrt`、`floor`、`round`、`abs`、四则运算由 IEEE 754 规定为正确舍入，保持不变。

影响面：usvg 把 `<circle>`、`<ellipse>`、圆角 `<rect>` 与 path 的弧线 `A` 命令经 `kurbo::Arc`（`sin_cos`、`atan2`、`powi`）转成三次贝塞尔，内联 SVG 子元素的包围盒进入 L1；`common.rs` 的三次 / 四次方程求解（`cbrt`、`atan2`、`sin_cos`、`mul_add`）用于曲线极值与包围盒。

涉及文件：`Cargo.toml`（`libm` 改为必选依赖，`libm` 特性只剩转发给 `euclid?/libm`）、`src/lib.rs`、`src/det_math.rs`、`src/affine.rs`、`src/arc.rs`、`src/circle.rs`、`src/common.rs`、`src/cubicbez.rs`、`src/ellipse.rs`、`src/fit.rs`、`src/mindist.rs`、`src/moments.rs`、`src/param_curve.rs`、`src/quadbez.rs`、`src/simplify.rs`、`src/stroke.rs`、`src/svg.rs`、`src/vec2.rs`。`src/common.rs` 里 no_std 时用的 `FloatFuncs`（本来就转发到 `libm`）未改。
