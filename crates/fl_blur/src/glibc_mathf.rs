//! 复现 Chrome / Skia 运算时用到的单精度超越函数，与参考端 Chrome 逐位相同（全仓只此一份）。
//!
//! Blink 与 Skia 的 CPU 路径直接调用 C 库的单精度超越函数：颜色运算（`ui/gfx/color_conversions.cc`、
//! `skia/ext/skcms_ext.cc`、`color_utils.cc`）、渐变取色、图片缩放的 mip 层级（`log2f`）、
//! `SkCubics`（`acosf` / `cbrtf` / `cosf`）等。参考答案在 CI 的 Linux 机器上生成
//! （Ubuntu 26.04，glibc 2.43，有 FMA），Chrome 158 动态链接宿主 glibc，所以这里要与 glibc 2.43
//! 的单精度实现相同，而不是与「正确舍入」或 musl 系 `libm` crate 相同。引擎里其余不复现
//! Chrome / Skia 运算的超越函数照旧用 `libm` crate（见 `clippy.toml` 与 docs/conformance.md）。
//!
//! - `powf` / `sinf` / `cosf` / `expf` / `log2f`：glibc 2.43 用的是 Arm 贡献的 Arm optimized-routines
//!   实现（`powf` 最大误差 0.82 ULP，`sinf` / `cosf` 0.56 ULP，`expf` 0.502 ULP，`log2f` 0.752 ULP），
//!   **不是**正确舍入；`libm` crate（FreeBSD 系）的舍入误差落在不同的输入上，两者末位会不同。
//!   **代码来源只有** Arm optimized-routines（<https://github.com/ARM-software/optimized-routines>，
//!   提交 `38b7e2becbc24c8818186f66497bbe3578e8162c`；Copyright (c) 2017-2026 / 2018-2026, Arm Limited；
//!   SPDX-License-Identifier: MIT OR Apache-2.0 WITH LLVM-exception，本仓按 MIT 使用，全文见
//!   `crates/fl_blur/LICENSE-ARM-OPTIMIZED-ROUTINES`，登记在仓库根 THIRD_PARTY_NOTICES）。glibc 只是
//!   逐位核对输出的对象，不取其源码。逐项对应（路径相对该提交的仓库根）：
//!   - `LOG2_TAB` / `LOG2_POLY`：`math/scalar/ha/powf_log2_data.c`（`POWF_SCALE` = 1）；`LOG2_TAB` 同时
//!     等于 `math/scalar/ha/log2f_data.c` 的 `tab`。`LOG2F_POLY`：`math/scalar/ha/log2f_data.c` 的 `poly`。
//!   - `EXP2F_TAB` / `EXP2F_POLY` / `EXP2F_SHIFT_SCALED` / `EXP2F_SHIFT`，以及 `expf` 的 `invln2_scaled`、
//!     `poly_scaled`：`math/scalar/ha/exp2f_data.c`（`N == 32` 分支）。
//!   - `log2_inline` / `exp2_inline` / `powf`：`math/scalar/ha/powf.c`；`checkint` / `zeroinfnan`：
//!     `math/powf_common.h`；`is_signaling`：`math/math_config.h` 的 `issignalingf_inline`。
//!   - `SinCos` / `sincos_table` / `INV_PIO4`：`math/scalar/sincosf.h` 的 `sincos_t` 与
//!     `math/scalar/sincosf_data.c` 的 `__sincosf_table`、`__inv_pio4`（无 `TOINT_INTRINSICS` 分支）。
//!   - `PI63` / `PIO4_BITS` / `abstop12` / `sinf_poly` / `reduce_fast` / `reduce_large`：`math/scalar/sincosf.h`。
//!   - `sinf` / `cosf`（共用 `sincos_one`）：`math/scalar/ha/sinf.c`、`math/scalar/ha/cosf.c`。
//!   - `expf`：`math/scalar/ha/expf.c`。`log2f`：`math/scalar/ha/log2f.c`。
//!   - 溢出 / 下溢 / 非法输入只取 `math/math_config.h` 里 `__math_oflowf` / `__math_uflowf` /
//!     `__math_divzerof` / `__math_invalidf` 在舍入到最近时的返回值，不设 `errno`。
//! - `atan2f` / `acosf` / `cbrtf`：glibc 2.41 起换成 CORE-MATH 的正确舍入实现，正确舍入的结果
//!   唯一，所以转给同样正确舍入的内置 `pxfm`。
//!
//! **FMA 合成**：参考机器的 glibc 以带 FMA 的指令集为基线编译（`third_party/rquickjs-sys/PATCHES.md`
//! P10 的 `tanh` 反汇编），GCC 默认 `-ffp-contract=fast`：一个乘法的结果只被加减法使用时合成为
//! 一条 FMA。下面按这条规则在对应位置用 `libm::fma`（精确的单次舍入，各平台相同），其余乘法、
//! 加法照常分开舍入。每个函数都在 glibc 2.43（Ubuntu 26.04）上对全部 2^32 个输入逐位核对过
//! （单参数函数；`powf` / `atan2f` 按 P10 的做法抽样核对）。
//!
//! 只复现返回值：不设置 `errno`、不产生浮点异常。

/// `powf_log2_data.tab`：(invc, logc)，`POWF_SCALE` = 1（x86-64 没有 `TOINT_INTRINSICS`）。
const LOG2_TAB: [(u64, u64); 16] = [
    (0x3ff661ec79f8f3be, 0xbfdefec65b963019),
    (0x3ff571ed4aaf883d, 0xbfdb0b6832d4fca4),
    (0x3ff49539f0f010b0, 0xbfd7418b0a1fb77b),
    (0x3ff3c995b0b80385, 0xbfd39de91a6dcf7b),
    (0x3ff30d190c8864a5, 0xbfd01d9bf3f2b631),
    (0x3ff25e227b0b8ea0, 0xbfc97c1d1b3b7af0),
    (0x3ff1bb4a4a1a343f, 0xbfc2f9e393af3c9f),
    (0x3ff12358f08ae5ba, 0xbfb960cbbf788d5c),
    (0x3ff0953f419900a7, 0xbfaa6f9db6475fce),
    (0x3ff0000000000000, 0x0000000000000000),
    (0x3fee608cfd9a47ac, 0x3fb338ca9f24f53d),
    (0x3feca4b31f026aa0, 0x3fc476a9543891ba),
    (0x3feb2036576afce6, 0x3fce840b4ac4e4d2),
    (0x3fe9c2d163a1aa2d, 0x3fd40645f0c6651c),
    (0x3fe886e6037841ed, 0x3fd88e9c2c1b9ff8),
    (0x3fe767dcf5534862, 0x3fdce0a44eb17bcc),
];

/// `powf_log2_data.poly`。
const LOG2_POLY: [u64; 5] = [
    0x3fd27616c9496e0b,
    0xbfd71969a075c67a,
    0x3fdec70a6ca7badd,
    0xbfe7154748bef6c8,
    0x3ff71547652ab82b,
];

/// `exp2f_data.tab[i] = uint(2^(i/N)) - (i << 52-BITS)`，N = 32。
const EXP2F_TAB: [u64; 32] = [
    0x3ff0000000000000,
    0x3fefd9b0d3158574,
    0x3fefb5586cf9890f,
    0x3fef9301d0125b51,
    0x3fef72b83c7d517b,
    0x3fef54873168b9aa,
    0x3fef387a6e756238,
    0x3fef1e9df51fdee1,
    0x3fef06fe0a31b715,
    0x3feef1a7373aa9cb,
    0x3feedea64c123422,
    0x3feece086061892d,
    0x3feebfdad5362a27,
    0x3feeb42b569d4f82,
    0x3feeab07dd485429,
    0x3feea47eb03a5585,
    0x3feea09e667f3bcd,
    0x3fee9f75e8ec5f74,
    0x3feea11473eb0187,
    0x3feea589994cce13,
    0x3feeace5422aa0db,
    0x3feeb737b0cdc5e5,
    0x3feec49182a3f090,
    0x3feed503b23e255d,
    0x3feee89f995ad3ad,
    0x3feeff76f2fb5e47,
    0x3fef199bdd85529c,
    0x3fef3720dcef9069,
    0x3fef5818dcfba487,
    0x3fef7c97337b9b5f,
    0x3fefa4afa2a490da,
    0x3fefd0765b6e4540,
];

/// `exp2f_data.poly`。
const EXP2F_POLY: [u64; 3] = [0x3fac6af84b912394, 0x3fcebfce50fac4f3, 0x3fe62e42ff0c52d6];
/// `exp2f_data.shift_scaled` = 0x1.8p+52 / N。
const EXP2F_SHIFT_SCALED: u64 = 0x42e8000000000000;
const EXP2F_TABLE_BITS: u32 = 5;
const POWF_LOG2_TABLE_BITS: u32 = 4;
const SIGN_BIAS: u32 = 1 << (EXP2F_TABLE_BITS + 11);

fn d(bits: u64) -> f64 {
    f64::from_bits(bits)
}

/// `log2_inline`：x = 2^k z，z 在 [OFF, 2·OFF]，查表后用 5 次多项式求 log1p(z/c - 1)/ln2。
fn log2_inline(ix: u32) -> f64 {
    const OFF: u32 = 0x3f33_0000;
    let tmp = ix.wrapping_sub(OFF);
    let i = ((tmp >> (23 - POWF_LOG2_TABLE_BITS)) % (1 << POWF_LOG2_TABLE_BITS)) as usize;
    let top = tmp & 0xff80_0000;
    let iz = ix.wrapping_sub(top);
    // 算术右移（POWF_SCALE_BITS = 0）。
    let k = (top as i32) >> 23;
    let (invc, logc) = (d(LOG2_TAB[i].0), d(LOG2_TAB[i].1));
    let z = f64::from(f32::from_bits(iz));
    let a = LOG2_POLY.map(d);

    // r = z * invc - 1：乘法只被减法使用，合成 FMA。
    let r = libm::fma(z, invc, -1.0);
    let y0 = logc + f64::from(k);

    let r2 = r * r;
    let y = libm::fma(a[0], r, a[1]);
    let p = libm::fma(a[2], r, a[3]);
    let r4 = r2 * r2;
    let q = libm::fma(a[4], r, y0);
    let q = libm::fma(p, r2, q);
    libm::fma(y, r4, q)
}

/// `exp2_inline`（无 `TOINT_INTRINSICS`）：x = k/N + r，r 在 [-1/(2N), 1/(2N)]。
fn exp2_inline(xd: f64, sign_bias: u32) -> f64 {
    let shift = d(EXP2F_SHIFT_SCALED);
    let kd = xd + shift;
    let ki = kd.to_bits();
    let kd = kd - shift;
    let r = xd - kd;

    let c = EXP2F_POLY.map(d);
    let mut t = EXP2F_TAB[(ki % (1 << EXP2F_TABLE_BITS)) as usize];
    let ski = ki.wrapping_add(u64::from(sign_bias));
    t = t.wrapping_add(ski << (52 - EXP2F_TABLE_BITS));
    let s = f64::from_bits(t);
    let z = libm::fma(c[0], r, c[1]);
    let r2 = r * r;
    let y = libm::fma(c[2], r, 1.0);
    let y = libm::fma(z, r2, y);
    y * s
}

/// 0：不是整数，1：奇数，2：偶数。参数是非零有限数的位表示。
fn checkint(iy: u32) -> u32 {
    let e = (iy >> 23) & 0xff;
    if e < 0x7f {
        return 0;
    }
    if e > 0x7f + 23 {
        return 2;
    }
    if iy & ((1 << (0x7f + 23 - e)) - 1) != 0 {
        return 0;
    }
    if iy & (1 << (0x7f + 23 - e)) != 0 {
        return 1;
    }
    2
}

/// 0、无穷或 NaN 的位表示。
fn zeroinfnan(ix: u32) -> bool {
    (2u32.wrapping_mul(ix)).wrapping_sub(1) >= 2u32.wrapping_mul(0x7f80_0000).wrapping_sub(1)
}

/// `issignalingf_inline`（`IEEE_754_2008_SNAN`）：安静位为 0 的 NaN。
fn is_signaling(ix: u32) -> bool {
    2u32.wrapping_mul(ix ^ 0x0040_0000) > 2u32.wrapping_mul(0x7fc0_0000)
}

fn signed(sign_bias: u32, v: f32) -> f32 {
    if sign_bias != 0 {
        -v
    } else {
        v
    }
}

/// `powf`（optimized-routines `math/scalar/ha/powf.c`，`WANT_ROUNDING`，舍入到最近）。
pub fn powf(x: f32, y: f32) -> f32 {
    let mut sign_bias = 0u32;
    let mut ix = x.to_bits();
    let iy = y.to_bits();
    if ix.wrapping_sub(0x0080_0000) >= 0x7f80_0000 - 0x0080_0000 || zeroinfnan(iy) {
        // x 是次正规数、0、无穷或 NaN，或者 y 是 0、无穷或 NaN。
        if zeroinfnan(iy) {
            // powf.c 用 `issignalingf_inline`：只有信号 NaN 才返回 x + y，安静 NaN 也得 1。
            if 2u32.wrapping_mul(iy) == 0 {
                return if is_signaling(ix) { x + y } else { 1.0 };
            }
            if ix == 0x3f80_0000 {
                return if is_signaling(iy) { x + y } else { 1.0 };
            }
            if 2u32.wrapping_mul(ix) > 2u32.wrapping_mul(0x7f80_0000)
                || 2u32.wrapping_mul(iy) > 2u32.wrapping_mul(0x7f80_0000)
            {
                return x + y;
            }
            if 2u32.wrapping_mul(ix) == 2 * 0x3f80_0000 {
                return 1.0;
            }
            if (2u32.wrapping_mul(ix) < 2 * 0x3f80_0000) == (iy & 0x8000_0000 == 0) {
                return 0.0;
            }
            return y * y;
        }
        if zeroinfnan(ix) {
            let mut x2 = x * x;
            if ix & 0x8000_0000 != 0 && checkint(iy) == 1 {
                x2 = -x2;
            }
            return if iy & 0x8000_0000 != 0 { 1.0 / x2 } else { x2 };
        }
        // x、y 都是非零有限数。
        if ix & 0x8000_0000 != 0 {
            match checkint(iy) {
                0 => return f32::NAN,
                1 => sign_bias = SIGN_BIAS,
                _ => {}
            }
            ix &= 0x7fff_ffff;
        }
        if ix < 0x0080_0000 {
            // 次正规数规格化，使指数为负。
            ix = (f32::from_bits(ix) * f32::from_bits(0x4b00_0000)).to_bits();
            ix &= 0x7fff_ffff;
            ix = ix.wrapping_sub(23 << 23);
        }
    }
    let ylogx = f64::from(y) * log2_inline(ix);

    // |y·log2(x)| >= 126。
    if ((ylogx.to_bits() >> 47) & 0xffff) >= (126.0f64.to_bits() >> 47) {
        if ylogx > d(0x405fffffffd1d571) {
            // |x^y| > 0x1.ffffffp127：__math_oflowf，0x1p97f * 0x1p97f 上溢为 ±∞。
            return signed(sign_bias, f32::INFINITY);
        }
        // powf.c 接着的 `ylogx > 0x1.fffffffa3aae2p+6` 分支只在 WANT_ERRNO 时编译，且只在向外舍入的
        // 模式下才报上溢；舍入到最近时这一窗口（|x^y| 在 0x1.fffffep127 与 0x1.ffffffp127 之间）
        // 照常交给 exp2_inline，双精度结果转单精度时自己决定是 FLT_MAX 还是 ∞。
        if ylogx <= -150.0 {
            // __math_uflowf：0x1p-95f * 0x1p-95f 下溢为 ±0。
            return signed(sign_bias, 0.0);
        }
    }
    exp2_inline(ylogx, sign_bias) as f32
}

/// `sincos_t`：正弦在四个象限的符号、2/π·2^24、π/2、余弦与正弦多项式。
struct SinCos {
    sign: [f64; 4],
    hpi_inv: f64,
    hpi: f64,
    c: [f64; 5],
    s: [f64; 3],
}

/// `__sincosf_table[0]` / `[1]`：第二项的余弦多项式取负，用来免费得到 -cos。
fn sincos_table(i: usize) -> SinCos {
    let neg = if i == 0 { 1.0 } else { -1.0 };
    SinCos {
        sign: [1.0, -1.0, -1.0, 1.0],
        hpi_inv: d(0x41645f306dc9c883),
        hpi: d(0x3ff921fb54442d18),
        c: [
            neg,
            neg * d(0xbfdffffffd0c621c),
            neg * d(0x3fa55553e1068f19),
            neg * d(0xbf56c087e89a359d),
            neg * d(0x3ef99343027bf8c3),
        ],
        s: [
            d(0xbfc555545995a603),
            d(0x3f81107605230bc4),
            d(0xbf2994eb3774cf24),
        ],
    }
}

/// 4/π 的 192 位表；每项只比前一项多 8 位，避免非对齐读取。
const INV_PIO4: [u32; 24] = [
    0xa2, 0xa2f9, 0xa2f983, 0xa2f9836e, 0xf9836e4e, 0x836e4e44, 0x6e4e4415, 0x4e441529, 0x441529fc,
    0x1529fc27, 0x29fc2757, 0xfc2757d1, 0x2757d1f5, 0x57d1f534, 0xd1f534dd, 0xf534ddc0, 0x34ddc0db,
    0xddc0db62, 0xc0db6295, 0xdb629599, 0x6295993c, 0x95993c43, 0x993c4390, 0x3c439041,
];

/// 2π·2^-64。
const PI63: u64 = 0x3c1921fb54442d18;
/// π/4 的单精度位表示。
const PIO4_BITS: u32 = 0x3f49_0fdb;

fn abstop12(bits: u32) -> u32 {
    (bits >> 20) & 0x7ff
}

/// `sinf_poly`：n 为偶数时求正弦多项式，奇数时求余弦多项式。
fn sinf_poly(x: f64, x2: f64, p: &SinCos, n: i32) -> f32 {
    if n & 1 == 0 {
        let x3 = x * x2;
        let s1 = libm::fma(x2, p.s[2], p.s[1]);
        let x7 = x3 * x2;
        let s = libm::fma(x3, p.s[0], x);
        libm::fma(x7, s1, s) as f32
    } else {
        let x4 = x2 * x2;
        let c2 = libm::fma(x2, p.c[4], p.c[3]);
        let c1 = libm::fma(x2, p.c[1], p.c[0]);
        let x6 = x4 * x2;
        let c = libm::fma(x4, p.c[2], c1);
        libm::fma(x6, c2, c) as f32
    }
}

/// `reduce_fast`：|x| < 120 时一次乘减求模 π/2，象限在 hpi_inv 预乘的 2^24 之上。
fn reduce_fast(x: f64, p: &SinCos) -> (f64, i32) {
    let r = x * p.hpi_inv;
    // C 的 (int32_t) 截断；|r| < 120·2^24/(π/2)，不会溢出。
    let n = ((r as i32).wrapping_add(0x80_0000)) >> 24;
    // x - n * hpi：乘法只被减法使用，合成 FMA。
    (libm::fma(-f64::from(n), p.hpi, x), n)
}

/// `reduce_large`：用 4/π 的 192 位表做 32×96 → 128 位乘法，得到精确的 2.62 定点余数。
fn reduce_large(xi: u32) -> (f64, i32) {
    let base = ((xi >> 26) & 15) as usize;
    let arr = &INV_PIO4[base..];
    let shift = (xi >> 23) & 7;
    let xi = ((xi & 0xff_ffff) | 0x80_0000) << shift;

    let res0 = u64::from(xi.wrapping_mul(arr[0]));
    let res1 = u64::from(xi) * u64::from(arr[4]);
    let res2 = u64::from(xi) * u64::from(arr[8]);
    let mut res0 = (res2 >> 32) | (res0 << 32);
    res0 = res0.wrapping_add(res1);

    let n = (res0.wrapping_add(1 << 61)) >> 62;
    res0 = res0.wrapping_sub(n << 62);
    let x = res0 as i64 as f64;
    (x * d(PI63), n as i32)
}

/// `sinf` / `cosf` 的公共部分；`cos` 为真时象限加一（`n ^ 1`）。
fn sincos_one(y: f32, cos: bool) -> f32 {
    let bits = y.to_bits();
    let x = f64::from(y);
    let t0 = sincos_table(0);
    if abstop12(bits) < abstop12(PIO4_BITS) {
        let x2 = x * x;
        if abstop12(bits) < abstop12(0x3980_0000) {
            // |y| < 2^-12。
            return if cos { 1.0 } else { y };
        }
        return sinf_poly(x, x2, &t0, i32::from(cos));
    }
    // q 决定符号与多项式表，n 决定正弦 / 余弦多项式。大参数的符号只并进 q（与上游相同）。
    let (x, n, q) = if abstop12(bits) < abstop12(120.0f32.to_bits()) {
        let (x, n) = reduce_fast(x, &t0);
        (x, n, n)
    } else if abstop12(bits) < abstop12(f32::INFINITY.to_bits()) {
        let sign = (bits >> 31) as i32;
        let (x, n) = reduce_large(bits);
        (x, n, n.wrapping_add(sign))
    } else {
        return f32::NAN;
    };
    let s = t0.sign[(q & 3) as usize];
    let p = if q & 2 != 0 { sincos_table(1) } else { t0 };
    let n = if cos { n ^ 1 } else { n };
    sinf_poly(x * s, x * x, &p, n)
}

/// `sinf`（optimized-routines `math/scalar/ha/sinf.c`）。
pub fn sinf(y: f32) -> f32 {
    sincos_one(y, false)
}

/// `cosf`（optimized-routines `math/scalar/ha/cosf.c`）。
pub fn cosf(y: f32) -> f32 {
    sincos_one(y, true)
}

/// glibc 2.43 `atan2f`（CORE-MATH，正确舍入）。
#[cfg(feature = "correctly-rounded")]
pub fn atan2f(y: f32, x: f32) -> f32 {
    pxfm::f_atan2f(y, x)
}

/// `exp2f_data.shift`：0x1.8p+52，舍入到整数用。
const EXP2F_SHIFT: u64 = 0x4338000000000000;

/// `expf`（optimized-routines `math/scalar/ha/expf.c`，x86-64 没有 `TOINT_INTRINSICS`）。
/// x·N/ln2 = k + r，exp(x) = 2^(k/N) · 2^(r/N)，2^(r/N) 用三次多项式。
pub fn expf(x: f32) -> f32 {
    let xd = f64::from(x);
    let abstop = (x.to_bits() >> 20) & 0x7ff;
    if abstop >= (88.0f32.to_bits() >> 20) {
        // |x| >= 88 或 NaN。
        if x.to_bits() == f32::NEG_INFINITY.to_bits() {
            return 0.0;
        }
        if abstop >= (f32::INFINITY.to_bits() >> 20) {
            return x + x;
        }
        if x > f32::from_bits(0x42b1_7217) {
            // x > log(0x1p128)：__math_oflowf。
            return f32::INFINITY;
        }
        if x < f32::from_bits(0xc2cf_f1b4) {
            // x < log(0x1p-150)：__math_uflowf。
            return 0.0;
        }
    }
    const N: f64 = (1u32 << EXP2F_TABLE_BITS) as f64;
    // `invln2_scaled` = 0x1.71547652b82fep+0 · N，`poly_scaled` = poly / N^3、N^2、N（N 是 2 的幂，精确）。
    let invln2n = d(0x3ff71547652b82fe) * N;
    let poly = EXP2F_POLY.map(d);
    let c = [poly[0] / (N * N * N), poly[1] / (N * N), poly[2] / N];
    let shift = d(EXP2F_SHIFT);
    // z = InvLn2N·xd 只被 `z + SHIFT` 与 `z - kd` 使用，两处都合成 FMA。
    let kd = libm::fma(invln2n, xd, shift);
    let ki = kd.to_bits();
    let kd = kd - shift;
    let r = libm::fma(invln2n, xd, -kd);
    let mut t = EXP2F_TAB[(ki % (1 << EXP2F_TABLE_BITS)) as usize];
    t = t.wrapping_add(ki << (52 - EXP2F_TABLE_BITS));
    let s = f64::from_bits(t);
    let z = libm::fma(c[0], r, c[1]);
    let r2 = r * r;
    let y = libm::fma(c[2], r, 1.0);
    let y = libm::fma(z, r2, y);
    (y * s) as f32
}

/// `log2f_data.poly`。
const LOG2F_POLY: [u64; 4] = [
    0xbfd712b6f70a7e4d,
    0x3fdecabf496832e0,
    0xbfe715479ffae3de,
    0x3ff715475f35c8b8,
];

/// `log2f`（optimized-routines `math/scalar/ha/log2f.c`，`WANT_ROUNDING`）。`log2f_data.tab` 与
/// `powf_log2_data.tab`（`POWF_SCALE` = 1）是同一张 (invc, log2(c)) 表。
pub fn log2f(x: f32) -> f32 {
    const OFF: u32 = 0x3f33_0000;
    const BITS: u32 = 4;
    let mut ix = x.to_bits();
    // x == 1 时直接返回 +0（向下舍入模式下的符号修正）。
    if ix == 0x3f80_0000 {
        return 0.0;
    }
    if ix.wrapping_sub(0x0080_0000) >= 0x7f80_0000 - 0x0080_0000 {
        // x < 0x1p-126、无穷或 NaN。
        if ix.wrapping_mul(2) == 0 {
            // __math_divzerof(1)。
            return f32::NEG_INFINITY;
        }
        if ix == 0x7f80_0000 {
            return x;
        }
        if (ix & 0x8000_0000) != 0 || ix.wrapping_mul(2) >= 0xff00_0000 {
            // __math_invalidf(x)：上游算 (x - x) / (x - x)，NaN 的符号与载荷随指令集而变；
            // 这里统一返回规范 NaN，保证各平台逐位相同（下游只按 NaN 处理）。
            return f32::NAN;
        }
        // 次正规数先规格化。
        ix = (x * f32::from_bits(0x4b00_0000)).to_bits();
        ix = ix.wrapping_sub(23 << 23);
    }
    let tmp = ix.wrapping_sub(OFF);
    let i = ((tmp >> (23 - BITS)) % (1 << BITS)) as usize;
    let top = tmp & 0xff80_0000;
    let iz = ix.wrapping_sub(top);
    let k = (tmp as i32) >> 23;
    let (invc, logc) = (d(LOG2_TAB[i].0), d(LOG2_TAB[i].1));
    let z = f64::from(f32::from_bits(iz));
    let a = LOG2F_POLY.map(d);
    // r = z·invc - 1：乘法只被减法使用，合成 FMA。
    let r = libm::fma(z, invc, -1.0);
    let y0 = logc + f64::from(k);
    let r2 = r * r;
    let y = libm::fma(a[1], r, a[2]);
    let y = libm::fma(a[0], r2, y);
    let p = libm::fma(a[3], r, y0);
    libm::fma(y, r2, p) as f32
}

/// glibc 2.43 `acosf`（CORE-MATH，正确舍入）。
#[cfg(feature = "correctly-rounded")]
pub fn acosf(x: f32) -> f32 {
    pxfm::f_acosf(x)
}

/// glibc 2.43 `cbrtf`（CORE-MATH，正确舍入）。
#[cfg(feature = "correctly-rounded")]
pub fn cbrtf(x: f32) -> f32 {
    pxfm::f_cbrtf(x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powf_exact_cases_and_specials() {
        assert_eq!(powf(4.0, 0.5), 2.0);
        assert_eq!(powf(2.0, 10.0), 1024.0);
        assert_eq!(powf(0.25, -1.0), 4.0);
        assert_eq!(powf(-2.0, 3.0), -8.0);
        assert_eq!(powf(1.0, f32::NAN), 1.0);
        assert_eq!(powf(f32::NAN, 0.0), 1.0);
        assert!(powf(-2.0, 0.5).is_nan());
        assert_eq!(powf(0.0, 2.4), 0.0);
        assert_eq!(powf(1e30, 10.0), f32::INFINITY);
        assert_eq!(powf(1e-30, 10.0), 0.0);
        // 次正规数底数。
        assert_eq!(powf(f32::from_bits(1), 0.0), 1.0);
        assert!(powf(f32::from_bits(1 << 20), 0.5) > 0.0);
    }

    #[test]
    fn powf_overflow_window_goes_through_exp2_inline() {
        // ylogx 落在 (0x1.fffffffa3aae2p+6, 0x1.fffffffd1d571p+6]：glibc 2.43 经 exp2_inline 得 ±FLT_MAX
        // （样本取自 tests/data/glibc_mathf/powf.txt）。
        let x = f32::from_bits(0x4c38_7069);
        let y = f32::from_bits(0x40a0_7522);
        assert_eq!(powf(x, y).to_bits(), 0x7f7f_ffff);
        let (x, y) = (f32::from_bits(0x0d8e_5968), f32::from_bits(0xbfa4_176f));
        assert_eq!(powf(x, y).to_bits(), 0x7f7f_ffff);
        // 越过窗口上界才直接上溢。
        assert_eq!(powf(2.0, 128.0), f32::INFINITY);
        assert_eq!(powf(-2.0, 129.0), f32::NEG_INFINITY);
    }

    #[test]
    fn powf_stays_within_glibc_error_bound() {
        // 0.82 ULP 的上界：与双精度参考值相差不超过 1 ULP。
        for i in 1..=255u32 {
            let x = (i as f32 / 255.0 + 0.055) / 1.055;
            let got = powf(x, 2.4);
            // 参考值的指数要用与被测调用相同的单精度 2.4（0x1.333334p+1），不是双精度 2.4。
            let want = libm::pow(f64::from(x), f64::from(2.4f32)) as f32;
            let ulps = (got.to_bits() as i64 - want.to_bits() as i64).abs();
            assert!(ulps <= 1, "x={x} got={got} want={want}");
        }
    }

    #[test]
    fn sinf_cosf_match_double_reference_within_one_ulp() {
        let mut v = -400.0f32;
        while v < 400.0 {
            for (got, want) in [
                (sinf(v), libm::sin(f64::from(v)) as f32),
                (cosf(v), libm::cos(f64::from(v)) as f32),
            ] {
                let ulps = (got.to_bits() as i64 - want.to_bits() as i64).abs();
                assert!(ulps <= 1, "v={v} got={got} want={want}");
            }
            v += 0.731;
        }
        assert_eq!(sinf(0.0), 0.0);
        assert_eq!(cosf(0.0), 1.0);
        assert!(sinf(f32::INFINITY).is_nan());
    }

    #[test]
    fn expf_log2f_exact_and_special_cases() {
        assert_eq!(expf(0.0), 1.0);
        assert_eq!(expf(f32::NEG_INFINITY), 0.0);
        assert_eq!(expf(100.0), f32::INFINITY);
        assert_eq!(expf(-110.0), 0.0);
        assert!(expf(f32::NAN).is_nan());
        assert_eq!(log2f(1.0), 0.0);
        assert_eq!(log2f(8.0), 3.0);
        assert_eq!(log2f(0.25), -2.0);
        assert_eq!(log2f(0.0), f32::NEG_INFINITY);
        assert!(log2f(-1.0).is_nan());
        assert_eq!(log2f(f32::from_bits(1)), -149.0);
    }

    #[test]
    fn expf_log2f_stay_within_glibc_error_bound() {
        let mut v = -87.0f32;
        while v < 88.0 {
            let ulps = (expf(v).to_bits() as i64
                - (libm::exp(f64::from(v)) as f32).to_bits() as i64)
                .abs();
            assert!(ulps <= 1, "expf({v})");
            v += 0.0137;
        }
        let mut v = 1e-30f32;
        while v < 1e30 {
            let ulps = (log2f(v).to_bits() as i64
                - (libm::log2(f64::from(v)) as f32).to_bits() as i64)
                .abs();
            assert!(ulps <= 1, "log2f({v})");
            v *= 1.013;
        }
    }

    #[test]
    #[cfg(feature = "correctly-rounded")]
    fn atan2f_quadrants() {
        assert_eq!(atan2f(0.0, 1.0), 0.0);
        assert_eq!(atan2f(1.0, 0.0), std::f32::consts::FRAC_PI_2);
        assert_eq!(atan2f(0.0, -1.0), std::f32::consts::PI);
    }
}
