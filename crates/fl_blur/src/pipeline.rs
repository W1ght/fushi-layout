//! 参考端 Skia 光栅流水线（`SkRasterPipeline`）的指令集档位，全仓统一的一条规则。
//!
//! # Chrome 158 的运行时检测
//!
//! - **SkOpts**（`src/core/SkOpts.cpp`，Skia chrome/m158 70d936b6）：`SkRasterPipeline_opts.h` 先按
//!   编译基线（Chromium 的 x86-64 基线低于 AVX2）生成默认阶段表，`SkOpts::Init` 再按
//!   `SkCpu::Supports` 替换：CPU 有 `ML3 = AVX2 | BMI1 | BMI2 | F16C | FMA`（x86-64-v3，即 HSW 档）
//!   时换成 `Init_ml3()`；Chromium 的 `skia/BUILD.gn` 在 `allow_avx512 = true`（默认值）时定义
//!   `SK_ENABLE_AVX512_OPTS`，CPU 还有 `ML4 = AVX512F | DQ | CD | BW | VL`（x86-64-v4，即 SKX 档）时
//!   再换成 `Init_ml4()`。`SkCpu` 只在 AMD 或带 `AVX512VBMI2` 的较新 Intel 上报告 AVX-512 位。
//! - **skcms**（`modules/skcms/skcms.cc` 的 `cpu_type()`）：自己用 cpuid / xgetbv 检测，要求
//!   SSE…SSE4.2、AVX、F16C、FMA 与 AVX2 才选 HSW；再有 AVX512F/DQ/CD/BW/VL 选 SKX，不看 VBMI2。
//!
//! # 各档对数值的影响
//!
//! - highp 阶段的 `mad` / `nmad`：基线（SSE2 / SSE4.1 / AVX）是 `f*m + a`（Chromium 全局
//!   `-ffp-contract=off`，编译器不会自行合并），ML3 是 `_mm256_fmadd_ps`，ML4 是
//!   `_mm512_fmadd_ps`——**ML3 与 ML4 都是一次舍入的融合乘加，结果相同**。
//! - `rcp_fast` / `rsqrt` 的近似指令：ML3 用 `rcpps` / `rsqrtps`（12 位，Intel 与 AMD 的近似表
//!   不同），ML4 用 `rcp14` / `rsqrt14`。用到它们的阶段在参考机器上随 CPU 型号变化，无法确定性对齐，
//!   移植时须改走不用近似倒数的路径或另行登记；本仓移植的阶段（矩阵、双线性、`accumulate`、
//!   `unpremul`、`parametric`、`store_8888`）都不用。
//! - lowp 阶段：`mad` 写成 `a + f*m`（不合并），其余是 16 位整数运算；`floor_`、`mulhrs` 等各档
//!   等价，x86 上逐位相同（NEON 的 `div255` 不同，参考机器不是 ARM）。
//! - skcms：`skcms_TransformHsw.cc` 在 Linux 只加 `-mavx2 -mf16c`，SKX 加 x86-64-v4；源码里没有显式
//!   FMA，Chromium 又全局禁止浮点收缩，所以 Baseline / HSW / SKX 的数值相同；`skcms_TransferFunction_invert`
//!   等参数推导是标量代码。skcms 本体因此只需按普通四则运算移植。
//!
//! # 参考机器与本仓的取舍
//!
//! CI 的 reference job 跑在 GitHub hosted `ubuntu-latest`（x86_64）。这批 Azure 虚拟机常见的是
//! AMD EPYC 7763（Zen 3：AVX2 + FMA + F16C + BMI，无 AVX-512 → SkOpts ML3、skcms HSW），也可能
//! 分到 Intel Xeon（Ice Lake 8370C 有 AVX-512 与 VBMI2 → ML4 / SKX；Cascade Lake 8272CL 无 VBMI2 →
//! SkOpts 仍是 ML3，skcms 是 SKX）。这些组合在本仓移植的阶段上数值全部一致：highp 乘加都是融合的，
//! lowp 与 skcms 不随档位变化。reference job 会把 CPU 型号与关键指令集打进日志备查。
//!
//! 因此全仓固定按 [`RASTER_PIPELINE_TIER`]（HSW：融合乘加）移植 highp 阶段，乘加一律经
//! [`mad`] / [`nmad`]（`libm::fmaf`，纯软件实现，不依赖本机是否有 FMA 指令），lowp 阶段经
//! [`lowp_mad`]。引擎输出与运行引擎的 CPU 无关。

/// Skia 光栅流水线的指令集档位。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// 编译基线（SSE2 … AVX）：`mad` 是先乘后加，两次舍入。
    Baseline,
    /// x86-64-v3（`Init_ml3`）：`mad` 是融合乘加。
    Hsw,
    /// x86-64-v4（`Init_ml4`）：`mad` 同样是融合乘加，只有近似倒数指令与 HSW 不同。
    Skx,
}

/// 参考机器上 highp 阶段所在的档位（理由见模块文档）。所有移植 highp 阶段的代码
/// （`fl_blur`、resvg 补丁 P4、引擎的图片缩放等）都按它取乘加的舍入方式，不各自假设。
pub const RASTER_PIPELINE_TIER: Tier = Tier::Hsw;

/// highp 的 `mad(f, m, a) = f·m + a`。
pub fn mad(f: f32, m: f32, a: f32) -> f32 {
    match RASTER_PIPELINE_TIER {
        Tier::Baseline => f * m + a,
        Tier::Hsw | Tier::Skx => libm::fmaf(f, m, a),
    }
}

/// highp 的 `nmad(f, m, a) = a - f·m`。
pub fn nmad(f: f32, m: f32, a: f32) -> f32 {
    match RASTER_PIPELINE_TIER {
        Tier::Baseline => a - f * m,
        Tier::Hsw | Tier::Skx => libm::fmaf(-f, m, a),
    }
}

/// lowp 的 `mad(f, m, a) = a + f·m`：各档都不合并，两次舍入。
pub fn lowp_mad(f: f32, m: f32, a: f32) -> f32 {
    a + f * m
}

/// highp `round`（`cvtps2dq`，默认舍入模式）：向最近偶数取整。
pub fn round_even(v: f32) -> i32 {
    libm::rintf(v) as i32
}

/// highp `to_unorm(v, 255)`：`round(min(max(0, mad(v, 255, 0)), 255))`。
/// `mad(v, 255, 0)` 的融合与否不影响结果（加 0 不再舍入）。
pub fn to_unorm(v: f32) -> u8 {
    let v = mad(v, 255.0, 0.0);
    // `max(0, v)` 是 `maxps(0, v)`：`0 > v ? 0 : v`；`min(v, 255)` 是 `minps(v, 255)`：
    // `v < 255 ? v : 255`。两者遇 NaN 都取第二个操作数，NaN 最终得 255。
    let v = if 0.0 > v { 0.0 } else { v };
    let v = if v < 255.0 { v } else { 255.0 };
    round_even(v) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mad_rounds_once_like_fma() {
        // 1 + 2⁻²³ 的平方：分开算丢掉 2⁻⁴⁶ 项，融合乘加保留。
        let x = 1.0 + f32::EPSILON;
        let a = -(1.0 + 2.0 * f32::EPSILON);
        assert_eq!(x * x + a, 0.0);
        assert!(mad(x, x, a) > 0.0);
        assert_eq!(lowp_mad(x, x, a), 0.0);
        assert_eq!(nmad(x, x, -a), -mad(x, x, a));
    }

    #[test]
    fn to_unorm_rounds_half_to_even() {
        assert_eq!(round_even(0.5), 0);
        assert_eq!(round_even(1.5), 2);
        assert_eq!(round_even(2.5), 2);
        assert_eq!(to_unorm(1.0), 255);
        assert_eq!(to_unorm(-1.0), 0);
        assert_eq!(to_unorm(2.0), 255);
        assert_eq!(to_unorm(f32::NAN), 255);
    }
}
