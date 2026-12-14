# tiny-skia 内置副本的补丁说明

- 上游：crates.io `tiny-skia` 0.11.4（原包 SHA-256 `83d13394d44dae3207b52a326c0c85a8bf87f1541f23b0d143811088497b09ab`；发布提交 RazrFalcon/tiny-skia@`ce3fe9bab0659fb928d6c22c03b74e009a8a2b77`，见 `.cargo_vcs_info.json`）。
- 许可证：BSD-3-Clause（`LICENSE`），许可证文件随源码原样保留；补丁新增的文件随所在 crate 的许可证发布。
- 与原包的差异全部登记在 `third_party/patches/tiny-skia.patch`（`git diff --no-index` 生成），`node third_party/check_vendor.mjs` 校验「原包 + 补丁 = 内置副本」、补丁里每个文件都在本文点名、编译源码里没有平台 libm 与架构相关调用；CI 的 `rust` job 运行它。改了内置源码后用 `node third_party/check_vendor.mjs --write tiny-skia` 重新生成补丁，并在下面登记。
- 由仓库根 `Cargo.toml` 的 `[patch.crates-io]` 引入，不是工作区成员（`exclude`），不跑本仓的 fmt / clippy。

## P1 超越函数改走 `libm`

`src/det_math.rs`（新增）定义 crate 内部的 `DetMath` trait，给 `f32` / `f64` 提供 `det_sin`、`det_cos`、`det_tan`、`det_asin`、`det_acos`、`det_atan`、`det_atan2`、`det_sin_cos`、`det_sinh` 等双曲函数、`det_exp`、`det_exp2`、`det_exp_m1`、`det_ln`、`det_ln_1p`、`det_log`、`det_log2`、`det_log10`、`det_powf`、`det_cbrt`、`det_hypot`（实现都是纯 Rust 的 `libm` crate 0.2.16）、`det_powi`（与 compiler-rt `__powidf2` / `__powisf2` 相同的二进制幂，只用乘法与一次倒数）和 `det_mul_add`（`libm::fma` / `fmaf`）。`src/lib.rs` 声明 `mod det_math;`，`Cargo.toml` 加必选依赖 `libm = "0.2.16"`。各调用点把标准库方法 `x.sin()` 改写为 `x.det_sin()`，并在文件头 `use crate::det_math::DetMath;`；除此之外不改任何算法与常量。

原因：标准库的这些方法调用平台 C 库（glibc / MSVC CRT / Apple libm / Android bionic），末位结果可能不同；`powi` 由 LLVM 展开或调 compiler-rt，`mul_add` 在没有 FMA 指令的目标上调平台 `fma`。同一输入因此可能在不同平台产出不同的几何或像素（fushi-layout 要求 L1 转储、显示列表与 `fl-display/1` 帧跨平台逐字节相同，见仓库 `docs/conformance.md`「跨平台确定性」）。`sqrt`、`floor`、`round`、`abs`、四则运算由 IEEE 754 规定为正确舍入，保持不变。

影响面：`src/path64/cubic64.rs` 的三次方程三角解法（`acos`、`cos`），用于描边与曲线裁剪。

涉及文件：`Cargo.toml`、`src/lib.rs`、`src/det_math.rs`、`src/path64/cubic64.rs`。

## P2 光栅化只保留标量实现，删除 SSE2 / AVX / AVX2 / NEON / wasm simd128 分支

`src/wide/` 的向量类型原来按 `cfg(all(feature = "simd", target_feature = ...))` 在 x86 SSE2 / AVX / AVX2、aarch64 NEON、wasm simd128 与标量数组之间选实现。各架构的指令语义不同，同一输入的像素结果因此依赖编译目标：

- `recip_fast`：x86 的 `_mm_rcp_ps` 是约 12 位精度的近似倒数，NEON 是 `vrecpeq_f32` 加一步牛顿迭代，标量是精确的 `1.0 / x`（`pipeline/highp.rs` 的 color-dodge / color-burn 等混合模式经它）；`recip_sqrt` 同理（`_mm_rsqrt_ps` / `vrsqrteq_f32`）；
- `min` / `max`：SSE 的 `minps` / `maxps` 遇 NaN 返回第二个操作数，NEON 的 `vminq_f32` / `vmaxq_f32` 返回 NaN，wasm 的 `pmin` / `pmax` 又是另一种；
- `round` / `round_int` / `floor`：SSE4.1 `roundps`、SSE2 `cvtps2dq`、NEON `vrndnq` / `vcvtnq` 与标量的实现路径不同。

补丁对每个 `cfg_if!` 链只保留最后的标量分支（`[f32; 4]` / `[i32; 4]` / `[u32; 4]` / `[u16; 16]` 等数组，逐元素 IEEE 754 运算），删除其余分支与只服务于 NEON 的 `u16x16::split`、`impl_aarch64_call!`、`uint16x8_t` 导入，以及 `u32x4_t.rs` 里因此恒为真的 `cfg(not(all(feature = "simd", target_feature = "avx2")))`。标量分支是上游自带的实现（无 SIMD 目标与关闭 `simd` 特性时使用），逻辑未改。`Cargo.toml` 的 `simd` 特性保留为空操作，只为兼容依赖方（resvg 默认打开它）。代价是光栅化变慢；换来的是 x86_64、i686、aarch64、Android 上逐位相同的像素。

涉及文件：`Cargo.toml`、`src/wide/f32x4_t.rs`、`src/wide/f32x8_t.rs`、`src/wide/i32x4_t.rs`、`src/wide/i32x8_t.rs`、`src/wide/u16x16_t.rs`、`src/wide/u32x4_t.rs`、`src/wide/u32x8_t.rs`。
