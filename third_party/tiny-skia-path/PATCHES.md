# tiny-skia-path 内置副本的补丁说明

- 上游：crates.io `tiny-skia-path` 0.11.4（原包 SHA-256 `9c9e7fc0c2e86a30b117d0462aa261b72b7a99b7ebd7deb3a14ceda95c5bdc93`；发布提交 RazrFalcon/tiny-skia（`path/` 子目录）@`ce3fe9bab0659fb928d6c22c03b74e009a8a2b77`，见 `.cargo_vcs_info.json`）。
- 许可证：BSD-3-Clause（`LICENSE`），许可证文件随源码原样保留；补丁新增的文件随所在 crate 的许可证发布。
- 与原包的差异全部登记在 `third_party/patches/tiny-skia-path.patch`（`git diff --no-index` 生成），`node third_party/check_vendor.mjs` 校验「原包 + 补丁 = 内置副本」、补丁里每个文件都在本文点名、编译源码里没有平台 libm 与架构相关调用；CI 的 `rust` job 运行它。改了内置源码后用 `node third_party/check_vendor.mjs --write tiny-skia-path` 重新生成补丁，并在下面登记。
- 由仓库根 `Cargo.toml` 的 `[patch.crates-io]` 引入，不是工作区成员（`exclude`），不跑本仓的 fmt / clippy。

## P1 超越函数改走 `libm`

`src/det_math.rs`（新增）定义 crate 内部的 `DetMath` trait，给 `f32` / `f64` 提供 `det_sin`、`det_cos`、`det_tan`、`det_asin`、`det_acos`、`det_atan`、`det_atan2`、`det_sin_cos`、`det_sinh` 等双曲函数、`det_exp`、`det_exp2`、`det_exp_m1`、`det_ln`、`det_ln_1p`、`det_log`、`det_log2`、`det_log10`、`det_powf`、`det_cbrt`、`det_hypot`（实现都是纯 Rust 的 `libm` crate 0.2.16）、`det_powi`（与 compiler-rt `__powidf2` / `__powisf2` 相同的二进制幂，只用乘法与一次倒数）和 `det_mul_add`（`libm::fma` / `fmaf`）。`src/lib.rs` 声明 `mod det_math;`，`Cargo.toml` 加必选依赖 `libm = "0.2.16"`。各调用点把标准库方法 `x.sin()` 改写为 `x.det_sin()`，并在文件头 `use crate::det_math::DetMath;`；除此之外不改任何算法与常量。

原因：标准库的这些方法调用平台 C 库（glibc / MSVC CRT / Apple libm / Android bionic），末位结果可能不同；`powi` 由 LLVM 展开或调 compiler-rt，`mul_add` 在没有 FMA 指令的目标上调平台 `fma`。同一输入因此可能在不同平台产出不同的几何或像素（fushi-layout 要求 L1 转储、显示列表与 `fl-display/1` 帧跨平台逐字节相同，见仓库 `docs/conformance.md`「跨平台确定性」）。`sqrt`、`floor`、`round`、`abs`、四则运算由 IEEE 754 规定为正确舍入，保持不变。

影响面：`src/path_geometry.rs` 求三次曲线极值的三角解法（`acos`、`cos`）与 `cbrt` 近似（`powf`），用于描边、曲线细分与包围盒；`src/transform.rs` 的 `Transform::from_rotate`（`cos`、`sin`）。

`no-std-float` 特性原来打开可选依赖 `libm`，现在 `libm` 是必选依赖，该特性改为空列表；`src/scalar.rs` 里 no_std 时用的 `NoStdFloat`（本来就转发到 `libm`）未改。

涉及文件：`Cargo.toml`、`src/lib.rs`、`src/det_math.rs`、`src/path_geometry.rs`、`src/transform.rs`。

## P2 `StrokeDash` 公开虚线间隔与相位

`src/dash.rs`：给 `StrokeDash` 加两个只读访问器 `intervals()`（构造时给的间隔数组）与 `offset()`（规范到 `[0, 间隔和)` 的相位），不改任何算法。

原因：内置 tiny-skia 的补丁 P4 把纯色描边交给 fl_aaa 移植的 `SkDashPathEffect`，需要取回原始间隔与相位重新按 Skia 的规则构造虚线效果；`SkDashPathEffect` 对相位同样取模，传入规范后的相位结果不变。

涉及文件：`src/dash.rs`。
