# pxfm 内置副本的补丁说明

- 上游：crates.io `pxfm` 0.1.30（原包 SHA-256 `d55d956fa96f5ec02be2e13af0e20391a5aa83d6a074e3ad368959d0fab299ea`；发布提交 awxkee/pxfm@`acf7acd00cfc845307eda7b7b2de19e42303de82`，见 `.cargo_vcs_info.json`）。
- 许可证：BSD-3-Clause OR Apache-2.0（`LICENSE.md`、`LICENSE-APACHE.md`），许可证文件随源码原样保留。
- 与原包的差异全部登记在 `third_party/patches/pxfm.patch`（`git diff --no-index` 生成），`node third_party/check_vendor.mjs` 校验「原包 + 补丁 = 内置副本」、补丁里每个文件都在本文点名、编译源码里没有平台 libm 与架构相关调用（`#[cfg(test)]` 测试代码不编译进产物，不查）；CI 的 `rust` job 运行它。改了内置源码后用 `node third_party/check_vendor.mjs --write pxfm` 重新生成补丁，并在下面登记。
- 由仓库根 `Cargo.toml` 的 `[patch.crates-io]` 引入，不是工作区成员（`exclude`），不跑本仓的 fmt / clippy。使用者：`third_party/rquickjs-sys` 的 `src/det_math.rs`（词典脚本 QuickJS 的 `Math.*`，见该目录 PATCHES.md P10）。

## 为什么用 pxfm

参考端 Chrome（V8）的 `Math.acos` / `asin` / `atan` / `atan2` / `cos` / `exp` / `expm1` / `log` / `log1p` / `log2` / `log10` / `cbrt` / `sin` / `tan` / `pow` 调用 LLVM libc，结果是正确舍入的（与真值最近的 binary64，唯一确定）。pxfm 用 CORE-MATH 一系的算法实现同样正确舍入的这些函数（文档标注最大误差 0.5 ulp），纯 Rust；只要它在每个平台上走同一条路径，词典脚本算出的数值就与 Chrome 一致、各平台逐字节相同。`libm` crate（musl / fdlibm 系）不是正确舍入的，例如 `atan2(-2.3, 0.7)`、`pow(10.25, -3)` 与 Chrome 差一个 ulp。

## P1 折叠架构与 CPU 特性分支：所有平台走同一条「有 FMA」路径，FMA 用 `libm::fma`

**问题**：原包按 `target_arch` / `target_feature = "fma"` 选择代码路径（aarch64 与带 FMA 的 x86 用 `f64::mul_add`，其余用 `a * b + c`），x86 上还用 `is_x86_feature_detected!` 在运行时切换到 `#[target_feature(enable = "avx", enable = "fma")]` 的实现；`floor` / `round` 等在 x86 上另有 SSE4.1 分支。同一输入在不同 CPU 上执行不同的运算序列；正确舍入的论证虽然覆盖各条路径，但跨平台逐位相同不应依赖这一点，而且 `f64::mul_add` 在没有 FMA 指令的目标上调用平台 C 库的 `fma`。

**修改**：

1. 所有含 `target_arch` / `target_feature` 的 `#[cfg(...)]` 按固定的虚拟配置求值后删除：`target_arch = "aarch64"`、`target_feature` 只含 `"fma"`（即原包在 aarch64 上的路径：一律用 FMA、没有运行时分派）。谓词为真的只删属性，为假的连同其后的条目（语句块、函数、`use`、`impl` 等）一起删除；与架构无关的 `cfg(test)`、`feature = ...` 保持原样。x86 专用的 `#[target_feature]` 函数、`is_x86_feature_detected!` 分派与 `std::sync::OnceLock` 缓存因此全部消失。
2. 剩余代码里的 `f64::mul_add(` / `f32::mul_add(` 改为 `libm::fma(` / `libm::fmaf(`（`libm` crate 0.2.16 的 `fma` 按 IEEE 754 精确实现，结果与硬件 FMA 一致，与平台无关）；`Cargo.toml` 增加依赖 `libm = "0.2.16"`。

除此之外不改任何算法与常量。折叠是机械变换，由仓库外的一次性脚本完成，结果完整记录在补丁里；`check_vendor.mjs` 的禁用规则（`target_feature`、`core::arch` / `std::arch`、`is_*_feature_detected!`、`f32` / `f64::mul_add`）保证没有遗漏。

**验证**：对 acos … tanh、atan2、pow 共 5100 个随机输入（覆盖各函数的主要定义域），折叠后的结果与 mpmath 400 位精度求值再按最近偶数舍入的结果逐位相同；`fl_script` 的 `math_functions_use_deterministic_libm` 按同一方法核对 QuickJS 的 `Math.*`，在 linux-x86_64 / i686 / aarch64、windows-x86_64 / i686、macos-arm64、Android 上运行（CI `determinism` 矩阵）。

**代价**：没有硬件 FMA 的目标上 `libm::fma` 是软件实现，比硬件慢；只用于词典脚本的 `Math.*`，可以接受。

涉及文件：`Cargo.toml`（`libm` 依赖）、`src/acos.rs`、`src/acosf.rs`、`src/acospi.rs`、`src/acospif.rs`、`src/asin.rs`、`src/asinf.rs`、`src/asinpi.rs`、`src/asinpif.rs`、`src/bessel/i0f.rs`、`src/bessel/i1ef.rs`、`src/bessel/j0.rs`、`src/bessel/j0f.rs`、`src/bessel/jincpif.rs`、`src/bessel/y1.rs`、`src/common.rs`、`src/compound/compound_d.rs`、`src/compound/compound_m1.rs`、`src/compound/compound_m1f.rs`、`src/compound/powm1f.rs`、`src/cube_roots/cbrt.rs`、`src/cube_roots/cbrtf.rs`、`src/cube_roots/rcbrt.rs`、`src/cube_roots/rcbrtf.rs`、`src/double_double.rs`、`src/err/erfcxf.rs`、`src/err/erff.rs`、`src/exponents/exp.rs`、`src/exponents/exp10.rs`、`src/exponents/exp10f.rs`、`src/exponents/exp10m1f.rs`、`src/exponents/exp2.rs`、`src/exponents/exp2f.rs`、`src/exponents/exp2m1.rs`、`src/exponents/exp2m1f.rs`、`src/exponents/expf.rs`、`src/exponents/expm1.rs`、`src/exponents/expm1f.rs`、`src/exponents/logisticf.rs`、`src/hyperbolic/coshf.rs`、`src/hyperbolic/sinhf.rs`、`src/hyperbolic/tanhf.rs`、`src/logs/fast_log.rs`、`src/logs/log.rs`、`src/logs/log10.rs`、`src/logs/log10dd.rs`、`src/logs/log10f.rs`、`src/logs/log10p1f.rs`、`src/logs/log10td.rs`、`src/logs/log1p.rs`、`src/logs/log1p_dd.rs`、`src/logs/log1pf.rs`、`src/logs/log1pmx.rs`、`src/logs/log2.rs`、`src/logs/log2dd.rs`、`src/logs/log2f.rs`、`src/logs/log2p1f.rs`、`src/logs/log2td.rs`、`src/logs/log_dd.rs`、`src/logs/log_td.rs`、`src/logs/logf.rs`、`src/logs/mod.rs`、`src/polyeval.rs`、`src/pow.rs`、`src/powf.rs`、`src/rounding/ceil.rs`、`src/rounding/floor.rs`、`src/rounding/round.rs`、`src/rounding/round_ties_even.rs`、`src/sin.rs`、`src/sin_cosf/argument_reduction.rs`、`src/sin_cosf/argument_reduction_pi.rs`、`src/sin_cosf/cosf.rs`、`src/sin_cosf/cospif.rs`、`src/sin_cosf/cscf.rs`、`src/sin_cosf/secf.rs`、`src/sin_cosf/sincosf.rs`、`src/sin_cosf/sincospif.rs`、`src/sin_cosf/sincpif.rs`、`src/sin_cosf/sinf.rs`、`src/sin_cosf/sinpif.rs`、`src/sincospi.rs`、`src/sincpi.rs`、`src/square_root/rsqrt.rs`、`src/square_root/sqrt1pm1.rs`、`src/square_root/sqrt1pm1f.rs`、`src/tangent/atan.rs`、`src/tangent/atan2.rs`、`src/tangent/atan2f.rs`、`src/tangent/atan2pi.rs`、`src/tangent/atan2pif.rs`、`src/tangent/atanf.rs`、`src/tangent/atanpi.rs`、`src/tangent/atanpif.rs`、`src/tangent/cotpi.rs`、`src/tangent/tanf.rs`、`src/tangent/tanpi.rs`、`src/tangent/tanpif.rs`、`src/triangle/cathetusf.rs`、`src/triangle/hypot3f.rs`、`src/triangle/hypotf.rs`。
