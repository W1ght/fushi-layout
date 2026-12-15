//! fushi-layout 的模糊核，逐位移植 Chromium 158 锁定的 Skia（`chrome/m158`，
//! 提交 70d936b61657a20bd03fe696c77e463d37eedb7d）里 CPU 光栅用到的两套算法。
//!
//! Skia 有两条互不相同的模糊路径，选核阈值与取整方式都不一样：
//!
//! | 路径 | 用在哪里 | σ 的分界 | 卷积 | 取整 |
//! |---|---|---|---|---|
//! | [`image`]：`SkBlurEngine` 的 `Raster8888BlurAlgorithm` | `SkImageFilters::Blur` / `DropShadow`：CSS `blur()`、`drop-shadow()`、`text-shadow`、`backdrop-filter`，SVG `feGaussianBlur` / `feDropShadow` | σ 先截到 532；窗口 `BoxBlurWindow(σ)`（f32）为 1 时恒等；σ ≤ 135 三次盒式；σ > 135 先缩放（[`rescale`]） | 三级累加和一趟完成 | 累加和预置 `(除数+1)/2`，乘 32 位定点倒数后取高 32 位 |
//! | [`mask`]：`SkMaskBlurFilter` | `SkMaskFilter::MakeBlur`：`box-shadow`（Blink 的 DrawLooper） | σ < 1/3 不模糊；σ < 2 用离散高斯核（贝塞尔函数）；σ ≥ 2 三次盒式（窗口按 f64 计算） | 高斯核 8.8 定点逐项截断；盒式同上 | 高斯：每个输出加一次 0x80 后取高字节；盒式：`(权重·和 + 2³¹) >> 32` |
//!
//! Chromium 在 `skia/config/SkUserConfig.h` 定义了 `SK_AVOID_SLOW_RASTER_PIPELINE_BLURS`，
//! 所以 8888 图像模糊不走 `GaussianPass`（σ < 2 的浮点高斯核），任何 σ 都是盒式近似；
//! 只有 A8 图像（本仓不产生）才在 σ < 2 时走浮点高斯。蒙版模糊是另一份实现，σ < 2 的
//! 整数高斯核来自 `SkGaussFilter`。单个矩形的蒙版模糊还有解析解 `SkBlurMask::BlurRect`
//! （[`mask::BlurRect`]），由 `SkBlurMaskFilterImpl::filterRectsToNine` 选用。
//!
//! 图像模糊任一轴 σ > 135 时 Skia 先缩小图像、在低分辨率上模糊、绘制时放大（[`rescale`]）。
//! 缩放与放大的双线性采样是光栅流水线阶段，乘加的舍入方式按 [`pipeline::RASTER_PIPELINE_TIER`]
//! （全仓统一的参考机器指令集档位）。
//!
//! 卷积本身全部是整数运算；只有窗口宽度、高斯核权重、矩形轮廓这类参数推导按 Skia 原样
//! 用 f32 / f64，超越函数走纯 Rust 的 `libm`，不经平台 C 库，全平台逐字节一致。
//!
//! ## no_std 的范围
//!
//! 本 crate 自身是 `no_std`（只用 `core` / `alloc` / `libm`），但这一承诺只在**不开**
//! `correctly-rounded` feature 时成立：该 feature 为 [`glibc_mathf`] 的 `atan2f` / `acosf` / `cbrtf`
//! 引入 `pxfm`，而 `pxfm` 依赖 `std`，开了之后整个依赖图就需要 std 目标。CI 的「fl_blur 的 no_std
//! 构建」只按默认 feature 在 `thumbv7em-none-eabihf` 上编译，守的也只是默认 feature 的情形。
#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod boxes;
mod gauss;
pub mod glibc_mathf;
pub mod image;
pub mod mask;
pub mod pipeline;
pub mod rescale;
