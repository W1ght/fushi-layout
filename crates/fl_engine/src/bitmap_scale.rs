//! 位图字形（CBDT / sbix / EBDT）缩放进字形图，逐位复现 Chrome 158 的 Skia
//! `SkFontationsScalerContext::generateBitmapImage`。Linux 的 tiny-skia 绘制端与 windows-skia
//! 绘制端共用本模块，两端都不再调用 Skia 自己的 `drawImage`。
//!
//! 上游步骤：在清零的字形图画布上依次 `translate(-left, -top)`、`concat(剩余矩阵)`、
//! `translate(次像素)`、`translate(外层偏移)`、`scale(ppem / strike)`、`translate(图内偏移)`、
//! （sbix）`translate(0, -图高)`，然后 `drawImage(src, 0, 0, SkSamplingOptions(kLinear, kNearest))`。
//! Chrome 的 Skia 配置（`skia/BUILD.gn` 定义 `SK_ENABLE_LEGACY_SHADERCONTEXT`，编译带
//! `-ffp-contract=off`，光栅管线档位按全仓统一的 `fl_blur::pipeline::RASTER_PIPELINE_TIER`，
//! 规则见 docs/conformance.md「参考端光栅流水线的指令集档位」）下，这次 `drawImage` 按源图格式与矩阵落到
//! 以下实现（`SkBitmapDevice::drawImageRect` → `SkDraw::drawBitmap` → `SkBlitter::Choose`）：
//!
//! 1. PNG 源（N32）且平移为整数、缩放使边界取整后等于原尺寸：精灵拷贝（`SkTreatAsSprite`）；
//! 2. PNG 源、逆矩阵只有缩放平移：旧式着色器 `SkBitmapProcState`——32.32 定点坐标、16.16 打包、
//!    4 位双线性权重（`filter_scale` + `S32_alpha_D32_filter_DX`），全部是整数运算；
//! 3. PNG 源、90° 旋转（侧转文字）：x86 没有 `S32_alpha_D32_filter_DXDY`，改走光栅管线 lowp
//!    `bilerp_clamp_8888`——坐标量化成 16.16 定点、Q15 乘法（`mulhrs`）插值；
//! 4. A8 源（单色 strike）：A8 目标只能走光栅管线，通用双线性只有 highp 实现
//!    （`bilinear_setup` / `bilinear_nx…` / `accumulate`，HSW 档的 `mad` 是融合乘加）；
//!    逆矩阵为整数平移时 `tweak_sampling` 降为最近邻。
//!
//! 每条路径都先经 `SkMipmapAccessor` 按逆矩阵选最近的 mip 层（`SkMipmap::ComputeLevel` 的
//! `-log2(scale) - 0.5` 四舍五入），mip 层由 `SkMipmapHQDownSampler` 逐级生成：偶数边 2 抽头盒式、
//! 奇数边 1-2-1 三角、长度 1 的边 1 抽头，整数求和后右移截断。
//!
//! 确定性：采样与下采样是整数 / 定点运算；坐标矩阵沿用 Skia 自己的单精度运算，按 `SkM44`、
//! `SkMatrix` 与各管线阶段的运算顺序逐个标量求值（不用 SIMD，加乘分开舍入；只有 highp 阶段的
//! `mad` 调 `fl_blur::pipeline::mad`，按统一档位决定是否融合乘加），IEEE 基本运算在各平台逐位相同。
//! https://skia.googlesource.com/skia/+/3279352fdf1fbbd01a6dd024a52d3f178a6d5f07/src/ports/SkTypeface_fontations.cpp
//! https://skia.googlesource.com/skia/+/3279352fdf1fbbd01a6dd024a52d3f178a6d5f07/src/core/SkBitmapProcState.cpp
//! https://skia.googlesource.com/skia/+/3279352fdf1fbbd01a6dd024a52d3f178a6d5f07/src/opts/SkRasterPipeline_opts.h

use crate::bitmap_glyph::{BitmapGlyph, Metrics, Pixels};
use fl_blur::pipeline::mad;

/// 缩放好的字形图。`left` / `top` 相对字形原点（设备像素）。
pub(crate) struct GlyphImage {
    pub(crate) left: i32,
    pub(crate) top: i32,
    /// 每行像素数；行数由 `pixels.len()` 与每像素字节数（`argb` 时 4，否则 1）得出。
    pub(crate) width: usize,
    /// `true`：预乘 RGBA（PNG 源，`kARGB32_Format`）；`false`：A8 覆盖率（单色 strike）。
    pub(crate) argb: bool,
    pub(crate) pixels: Vec<u8>,
}

/// `generateMetrics` + `generateBitmapImage`：字号 `ppem`（`fScale.y()`）、剩余矩阵
/// `remaining`（x' = m0·x + m2·y，y' = m1·x + m3·y）与次像素平移 `offset` 下的字形图。
/// 源图无法解码或字形图为空时返回 `None`。
pub(crate) fn render(
    glyph: &BitmapGlyph<'_>,
    ppem: f32,
    upem: u16,
    remaining: [f32; 4],
    offset: [f32; 2],
) -> Option<GlyphImage> {
    let source = Raster::decode(&glyph.pixels)?;
    let [left, top, right, bottom] = bounds(
        &glyph.metrics,
        (source.width, source.height),
        ppem,
        upem,
        remaining,
        offset,
    )?;
    let width = usize::try_from(i64::from(right) - i64::from(left)).ok()?;
    let height = usize::try_from(i64::from(bottom) - i64::from(top)).ok()?;
    // SkGlyph 的宽高是 16 位；再大的字形 Chrome 改走路径 / drawable，不在本模块范围。
    if width > usize::from(u16::MAX) || height > usize::from(u16::MAX) {
        return None;
    }
    let ctm = canvas_matrix(
        &glyph.metrics,
        source.height,
        ppem,
        upem,
        remaining,
        offset,
        [left, top],
    );
    let pixels = draw_image(&source, &ctm, width, height);
    Some(GlyphImage {
        left,
        top,
        width,
        argb: source.bpp == 4,
        pixels,
    })
}

/// 字号 `ppem`、恒等剩余矩阵、无次像素平移时位图字形的整数顶边（竖排原点用）。
pub(crate) fn top(glyph: &BitmapGlyph<'_>, ppem: f32, upem: u16) -> Option<f32> {
    let size = match &glyph.pixels {
        Pixels::Png(data) => png_size(data)?,
        Pixels::Alpha { width, height, .. } => (*width as usize, *height as usize),
    };
    let [_, top, _, _] = bounds(&glyph.metrics, size, ppem, upem, [1., 0., 0., 1.], [0., 0.])?;
    Some(top as f32)
}

// ---------------------------------------------------------------------------------------------
// 源图
// ---------------------------------------------------------------------------------------------

/// 一层像素：预乘 RGBA（`bpp == 4`）或 A8（`bpp == 1`），行紧密排列。
#[derive(Clone)]
struct Raster {
    width: usize,
    height: usize,
    bpp: usize,
    pixels: Vec<u8>,
}

impl Raster {
    /// PNG 按 Chrome 的 Rust PNG 解码器出 N32 预乘：调色板 / 灰度展开、16 位取高字节，
    /// 预乘 `(c·a + 127) / 255`（`RGBA_to_rgbA`，与 tiny-skia 的 `premultiply_u8` 逐值相同）；
    /// 解码到图像自身的色彩空间，不做色彩转换。
    fn decode(pixels: &Pixels<'_>) -> Option<Raster> {
        match pixels {
            Pixels::Png(data) => {
                let pixmap = tiny_skia::Pixmap::decode_png(data).ok()?;
                Some(Raster {
                    width: pixmap.width() as usize,
                    height: pixmap.height() as usize,
                    bpp: 4,
                    pixels: pixmap.take(),
                })
            }
            Pixels::Alpha {
                data,
                width,
                height,
            } => {
                let (width, height) = (*width as usize, *height as usize);
                (width > 0 && height > 0 && data.len() >= width * height).then(|| Raster {
                    width,
                    height,
                    bpp: 1,
                    pixels: data[..width * height].to_vec(),
                })
            }
        }
    }

    fn texel(&self, x: usize, y: usize) -> &[u8] {
        let i = (y * self.width + x) * self.bpp;
        &self.pixels[i..i + self.bpp]
    }
}

/// `SkImages::DeferredFromEncodedData` 只读 PNG 头就得到尺寸（IHDR 的宽高）。
fn png_size(data: &[u8]) -> Option<(usize, usize)> {
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    if data.len() < 24 || data[..8] != SIGNATURE || &data[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(data[16..20].try_into().ok()?) as usize;
    let height = u32::from_be_bytes(data[20..24].try_into().ok()?) as usize;
    (width > 0 && height > 0).then_some((width, height))
}

// ---------------------------------------------------------------------------------------------
// Skia 的取整与定点换算
// ---------------------------------------------------------------------------------------------

/// `SK_MaxS32FitsInFloat`。
const MAX_S32_FITS_IN_FLOAT: f32 = 2_147_483_520.;
/// `SK_MaxS64FitsInFloat`：`SK_MaxS64 >> 39 << 39`。
const MAX_S64_FITS_IN_FLOAT: f32 = 9_223_371_487_098_961_920.;

/// `sk_float_saturate2int`：NaN 取上限，越界饱和，其余向零截断。
fn saturate2int(x: f32) -> i32 {
    if x.is_nan() {
        return MAX_S32_FITS_IN_FLOAT as i32;
    }
    x.clamp(-MAX_S32_FITS_IN_FLOAT, MAX_S32_FITS_IN_FLOAT) as i32
}

/// `sk_float_saturate2int64`。
fn saturate2int64(x: f32) -> i64 {
    if x.is_nan() {
        return MAX_S64_FITS_IN_FLOAT as i64;
    }
    x.clamp(-MAX_S64_FITS_IN_FLOAT, MAX_S64_FITS_IN_FLOAT) as i64
}

/// `sk_float_round`：先升双精度再 `floor(x + 0.5)`。
fn round_to_scalar(x: f32) -> f32 {
    libm::floor(f64::from(x) + 0.5) as f32
}

/// `sk_float_round2int`。
fn round2int(x: f32) -> i32 {
    saturate2int(round_to_scalar(x))
}

fn floor2int(x: f32) -> i32 {
    saturate2int(libm::floorf(x))
}

fn ceil2int(x: f32) -> i32 {
    saturate2int(libm::ceilf(x))
}

/// `SkFloatToFixed3232`。
fn to_fixed3232(x: f32) -> i64 {
    saturate2int64(x * (65536. * 65536.))
}

/// `SK_ScalarNearlyZero`。
const NEARLY_ZERO: f32 = 1. / 4096.;

// ---------------------------------------------------------------------------------------------
// SkMatrix（无透视）
// ---------------------------------------------------------------------------------------------

const TRANSLATE_MASK: u8 = 0x01;
const SCALE_MASK: u8 = 0x02;
const AFFINE_MASK: u8 = 0x04;
const RECT_STAYS_RECT_MASK: u8 = 0x10;

/// 2×3 仿射矩阵，字段名同 `SkMatrix`：x' = sx·x + kx·y + tx，y' = ky·x + sy·y + ty。
#[derive(Clone, Copy, PartialEq, Debug)]
struct Mat {
    sx: f32,
    kx: f32,
    tx: f32,
    ky: f32,
    sy: f32,
    ty: f32,
}

impl Mat {
    const IDENTITY: Mat = Mat {
        sx: 1.,
        kx: 0.,
        tx: 0.,
        ky: 0.,
        sy: 1.,
        ty: 0.,
    };

    fn translate(tx: f32, ty: f32) -> Mat {
        Mat {
            tx,
            ty,
            ..Mat::IDENTITY
        }
    }

    fn scale(sx: f32, sy: f32) -> Mat {
        Mat {
            sx,
            sy,
            ..Mat::IDENTITY
        }
    }

    /// `fRemainingMatrix`：glyph_mask 的剩余矩阵 `[m0, m1, m2, m3]`。
    fn remaining([m0, m1, m2, m3]: [f32; 4]) -> Mat {
        Mat {
            sx: m0,
            ky: m1,
            kx: m2,
            sy: m3,
            tx: 0.,
            ty: 0.,
        }
    }

    /// `computeTypeMask`（`-0` 按 0 计，与 `SkScalarAs2sCompliment` 一致）。
    fn type_mask(&self) -> u8 {
        let mut mask = 0;
        if self.tx != 0. || self.ty != 0. {
            mask |= TRANSLATE_MASK;
        }
        if self.kx != 0. || self.ky != 0. {
            mask |= AFFINE_MASK | SCALE_MASK;
            if self.sx == 0. && self.sy == 0. {
                mask |= RECT_STAYS_RECT_MASK;
            }
        } else {
            if self.sx != 1. || self.sy != 1. {
                mask |= SCALE_MASK;
            }
            if self.sx != 0. && self.sy != 0. {
                mask |= RECT_STAYS_RECT_MASK;
            }
        }
        mask
    }

    /// `getType()`：不含 rectStaysRect 位。
    fn kind(&self) -> u8 {
        self.type_mask() & 0x0f
    }

    fn is_identity(&self) -> bool {
        self.kind() == 0
    }

    fn is_translate(&self) -> bool {
        self.kind() & !TRANSLATE_MASK == 0
    }

    fn is_scale_translate(&self) -> bool {
        self.kind() & AFFINE_MASK == 0
    }

    /// `SkMatrix::preTranslate`。
    fn pre_translate(&mut self, dx: f32, dy: f32) {
        if self.kind() <= TRANSLATE_MASK {
            self.tx += dx;
            self.ty += dy;
        } else {
            self.tx += self.sx * dx + self.kx * dy;
            self.ty += self.ky * dx + self.sy * dy;
        }
    }

    /// `SkMatrix::preScale(sx, sy)`。
    fn pre_scale(&mut self, sx: f32, sy: f32) {
        if sx == 1. && sy == 1. {
            return;
        }
        self.sx *= sx;
        self.ky *= sx;
        self.kx *= sy;
        self.sy *= sy;
    }

    /// `SkMatrix::postTranslate`。
    fn post_translate(&mut self, dx: f32, dy: f32) {
        self.tx += dx;
        self.ty += dy;
    }

    /// `SkMatrix::Concat(a, b)`（a · b）。
    fn concat(a: &Mat, b: &Mat) -> Mat {
        let (at, bt) = (a.kind(), b.kind());
        if at == 0 {
            return *b;
        }
        if bt == 0 {
            return *a;
        }
        if (at | bt) & AFFINE_MASK == 0 {
            return Mat {
                sx: a.sx * b.sx,
                sy: a.sy * b.sy,
                tx: a.sx * b.tx + a.tx,
                ty: a.sy * b.ty + a.ty,
                kx: 0.,
                ky: 0.,
            };
        }
        // `muladdmul`：两个乘积在双精度里相加后再降回单精度。
        let mam = |p: f32, q: f32, r: f32, s: f32| {
            (f64::from(p) * f64::from(q) + f64::from(r) * f64::from(s)) as f32
        };
        Mat {
            sx: mam(a.sx, b.sx, a.kx, b.ky),
            kx: mam(a.sx, b.kx, a.kx, b.sy),
            tx: mam(a.sx, b.tx, a.kx, b.ty) + a.tx,
            ky: mam(a.ky, b.sx, a.sy, b.ky),
            sy: mam(a.ky, b.kx, a.sy, b.sy),
            ty: mam(a.ky, b.tx, a.sy, b.ty) + a.ty,
        }
    }

    /// `SkMatrix::invert`。
    fn invert(&self) -> Option<Mat> {
        let kind = self.kind();
        if kind == 0 {
            return Some(*self);
        }
        if kind & !(SCALE_MASK | TRANSLATE_MASK) == 0 {
            if kind & SCALE_MASK != 0 {
                let isx = 1. / self.sx;
                let isy = 1. / self.sy;
                if !isx.is_finite() || !isy.is_finite() {
                    return None;
                }
                let itx = -self.tx * isx;
                let ity = -self.ty * isy;
                if !itx.is_finite() || !ity.is_finite() {
                    return None;
                }
                return Some(Mat {
                    sx: isx,
                    sy: isy,
                    tx: itx,
                    ty: ity,
                    kx: 0.,
                    ky: 0.,
                });
            }
            if !self.tx.is_finite() || !self.ty.is_finite() {
                return None;
            }
            return Some(Mat::translate(-self.tx, -self.ty));
        }
        let d = |v: f32| f64::from(v);
        let det = d(self.sx) * d(self.sy) - d(self.kx) * d(self.ky);
        if (det as f32).abs() <= NEARLY_ZERO * NEARLY_ZERO * NEARLY_ZERO {
            return None;
        }
        let inv_det = 1. / det;
        let inv = Mat {
            sx: (d(self.sy) * inv_det) as f32,
            kx: (d(-self.kx) * inv_det) as f32,
            tx: ((d(self.kx) * d(self.ty) - d(self.sy) * d(self.tx)) * inv_det) as f32,
            ky: (d(-self.ky) * inv_det) as f32,
            sy: (d(self.sx) * inv_det) as f32,
            ty: ((d(self.ky) * d(self.tx) - d(self.sx) * d(self.ty)) * inv_det) as f32,
        };
        [inv.sx, inv.kx, inv.tx, inv.ky, inv.sy, inv.ty]
            .iter()
            .all(|v| v.is_finite())
            .then_some(inv)
    }

    /// `mapPoints` 按类型选的 `Trans_pts` / `Scale_pts` / `Affine_vpts`。
    fn map_point(&self, x: f32, y: f32) -> (f32, f32) {
        let kind = self.kind();
        if kind == 0 {
            (x, y)
        } else if kind == TRANSLATE_MASK {
            (x + self.tx, y + self.ty)
        } else if kind & AFFINE_MASK == 0 {
            (x * self.sx + self.tx, y * self.sy + self.ty)
        } else {
            (
                x * self.sx + y * self.kx + self.tx,
                y * self.sy + x * self.ky + self.ty,
            )
        }
    }

    /// `SkMatrix::mapRect`（无透视）。
    fn map_rect(&self, [l, t, r, b]: [f32; 4]) -> [f32; 4] {
        let sorted =
            |x0: f32, y0: f32, x1: f32, y1: f32| [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];
        if self.is_scale_translate() {
            let (x0, y0) = self.map_point(l, t);
            let (x1, y1) = self.map_point(r, b);
            return sorted(x0, y0, x1, y1);
        }
        let quad = [
            self.map_point(l, t),
            self.map_point(r, t),
            self.map_point(r, b),
            self.map_point(l, b),
        ];
        let mut out = [quad[0].0, quad[0].1, quad[0].0, quad[0].1];
        for (x, y) in &quad[1..] {
            out[0] = out[0].min(*x);
            out[1] = out[1].min(*y);
            out[2] = out[2].max(*x);
            out[3] = out[3].max(*y);
        }
        out
    }

    /// `SkMatrix::decomposeScale` 的缩放部分。
    fn decompose_scale(&self) -> Option<(f32, f32)> {
        let length = |x: f32, y: f32| {
            let mag2 = x * x + y * y;
            if mag2.is_finite() {
                libm::sqrtf(mag2)
            } else {
                libm::sqrt(f64::from(x) * f64::from(x) + f64::from(y) * f64::from(y)) as f32
            }
        };
        let sx = length(self.sx, self.ky);
        let sy = length(self.kx, self.sy);
        if !sx.is_finite() || !sy.is_finite() || sx.abs() <= NEARLY_ZERO || sy.abs() <= NEARLY_ZERO
        {
            return None;
        }
        Some((sx, sy))
    }
}

/// `SkCanvas` 的当前矩阵（`SkM44`）。只保留 2D 仿射分量，运算顺序照 `SkM44` 的列向量求值：
/// a = fMat[0]、b = fMat[1]、c = fMat[4]、d = fMat[5]、tx = fMat[12]、ty = fMat[13]。
#[derive(Clone, Copy)]
struct Ctm {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    tx: f32,
    ty: f32,
}

impl Ctm {
    const IDENTITY: Ctm = Ctm {
        a: 1.,
        b: 0.,
        c: 0.,
        d: 1.,
        tx: 0.,
        ty: 0.,
    };

    /// `SkCanvas::translate` → `SkM44::preTranslate(x, y, 0)`：`c0·x + (c1·y + (c2·0 + c3))`。
    fn translate(&mut self, x: f32, y: f32) {
        if x == 0. && y == 0. {
            return;
        }
        self.tx = self.a * x + (self.c * y + (0. * 0. + self.tx));
        self.ty = self.b * x + (self.d * y + (0. * 0. + self.ty));
    }

    /// `SkCanvas::scale` → `SkM44::preScale(x, y)`。
    fn scale(&mut self, x: f32, y: f32) {
        if x == 1. && y == 1. {
            return;
        }
        self.a *= x;
        self.b *= x;
        self.c *= y;
        self.d *= y;
    }

    /// `SkCanvas::concat(SkMatrix)` → `SkM44::setConcat(*this, SkM44(m))`：
    /// 新列 = `c0·r0 + (c1·r1 + (c2·r2 + c3·r3))`，r 为 m 的 4×4 列。
    fn concat(&mut self, m: &Mat) {
        if m.is_identity() {
            return;
        }
        let Ctm { a, b, c, d, tx, ty } = *self;
        // c2 的前两行恒为 0，c3 = (tx, ty, 0, 1)。
        let column = |r0: f32, r1: f32, r3: f32| {
            (
                a * r0 + (c * r1 + (0. * 0. + tx * r3)),
                b * r0 + (d * r1 + (0. * 0. + ty * r3)),
            )
        };
        let (na, nb) = column(m.sx, m.ky, 0.);
        let (nc, nd) = column(m.kx, m.sy, 0.);
        let (ntx, nty) = column(m.tx, m.ty, 1.);
        *self = Ctm {
            a: na,
            b: nb,
            c: nc,
            d: nd,
            tx: ntx,
            ty: nty,
        };
    }

    /// `SkM44::asM33`。
    fn as_mat(&self) -> Mat {
        Mat {
            sx: self.a,
            kx: self.c,
            tx: self.tx,
            ky: self.b,
            sy: self.d,
            ty: self.ty,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// generateMetrics / generateBitmapImage 的矩阵
// ---------------------------------------------------------------------------------------------

/// `generateMetrics` 的位图分支：剩余矩阵 · 外层偏移 · 缩放 · 图内偏移 · sbix 左下角原点，
/// 后乘次像素平移，映射源图矩形后 `roundOut`。
fn bounds(
    m: &Metrics,
    (width, height): (usize, usize),
    ppem: f32,
    upem: u16,
    remaining: [f32; 4],
    offset: [f32; 2],
) -> Option<[i32; 4]> {
    if upem == 0 || m.ppem_y <= 0. {
        return None;
    }
    let image_to_size = ppem / m.ppem_y;
    let units_to_size = ppem / f32::from(upem);
    let mut matrix = Mat::remaining(remaining);
    matrix.pre_translate(m.bearing_x * units_to_size, -m.bearing_y * units_to_size);
    matrix.pre_scale(image_to_size, image_to_size);
    matrix.pre_translate(m.inner_bearing_x, -m.inner_bearing_y);
    let height_adjustment = if m.origin_bottom_left {
        height as f32
    } else {
        0.
    };
    matrix.pre_translate(0., -height_adjustment);
    matrix.post_translate(offset[0], offset[1]);
    let r = matrix.map_rect([0., 0., width as f32, height as f32]);
    let b = [
        floor2int(r[0]),
        floor2int(r[1]),
        ceil2int(r[2]),
        ceil2int(r[3]),
    ];
    (b[0] < b[2] && b[1] < b[3]).then_some(b)
}

/// `generateBitmapImage` 画源图时的画布矩阵（`SkCanvas` 依次调用 translate / concat / scale）。
fn canvas_matrix(
    m: &Metrics,
    height: usize,
    ppem: f32,
    upem: u16,
    remaining: [f32; 4],
    offset: [f32; 2],
    [left, top]: [i32; 2],
) -> Mat {
    let mut ctm = Ctm::IDENTITY;
    ctm.translate(-(left as f32), -(top as f32));
    ctm.concat(&Mat::remaining(remaining));
    ctm.translate(offset[0], offset[1]);
    let image_to_size = ppem / m.ppem_y;
    let units_to_size = ppem / f32::from(upem);
    ctm.translate(m.bearing_x * units_to_size, -m.bearing_y * units_to_size);
    ctm.scale(image_to_size, image_to_size);
    ctm.translate(m.inner_bearing_x, -m.inner_bearing_y);
    let height_adjustment = if m.origin_bottom_left {
        height as f32
    } else {
        0.
    };
    ctm.translate(0., -height_adjustment);
    ctm.as_mat()
}

// ---------------------------------------------------------------------------------------------
// drawImage(src, 0, 0, {kLinear, kNearest}) 画进清零的字形图
// ---------------------------------------------------------------------------------------------

/// 整数矩形 `[left, top, right, bottom)`。
type IRect = [i32; 4];

fn intersect(a: IRect, b: IRect) -> Option<IRect> {
    let r = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    (r[0] < r[2] && r[1] < r[3]).then_some(r)
}

/// 设备矩阵 `m` 把 `src` 画进 `width × height` 的清零字形图；返回字形图像素。
/// 字形图是新建的透明画布，SrcOver 等于直接写入着色结果。
fn draw_image(src: &Raster, m: &Mat, width: usize, height: usize) -> Vec<u8> {
    let mut out = vec![0_u8; width * height * src.bpp];
    let clip: IRect = [0, 0, width as i32, height as i32];
    let image = [0., 0., src.width as f32, src.height as f32];
    // `clipped_out`：映射后的外接整数矩形与画布不相交就不画。
    let r = m.map_rect(image);
    let outer = [
        floor2int(r[0]),
        floor2int(r[1]),
        ceil2int(r[2]),
        ceil2int(r[3]),
    ];
    if intersect(outer, clip).is_none() {
        return out;
    }
    if src.bpp == 4 && treat_as_sprite(m, src.width, src.height) {
        sprite(src, m, &mut out, width, clip);
        return out;
    }
    // `Draw::drawRect`：矩形保持矩形（缩放平移或 90° 旋转）才按矩形填充；字形矩阵只有这两类。
    if m.type_mask() & RECT_STAYS_RECT_MASK == 0 {
        return out;
    }
    // 只映射两个角再排序（`mapPoints(rect_points)`），非抗锯齿填充按 `SkRect::round` 取整。
    let (x0, y0) = m.map_point(image[0], image[1]);
    let (x1, y1) = m.map_point(image[2], image[3]);
    let dev = [
        round2int(x0.min(x1)),
        round2int(y0.min(y1)),
        round2int(x0.max(x1)),
        round2int(y0.max(y1)),
    ];
    let Some(fill) = intersect(dev, clip) else {
        return out;
    };
    let Some(inv) = m.invert() else {
        return out;
    };
    let (level, upper_inv) = mip_level(src, &inv);
    let level = level.as_ref().unwrap_or(src);
    if src.bpp == 4 {
        if legacy_shader_can_handle(&inv) {
            legacy_bitmap_proc(level, &Mat::concat(&upper_inv, &inv), fill, &mut out, width);
        } else {
            lowp_bilerp_8888(level, &Mat::concat(&upper_inv, &inv), fill, &mut out, width);
        }
    } else {
        highp_alpha(level, &Mat::concat(&upper_inv, &inv), fill, &mut out, width);
    }
    out
}

/// `SkTreatAsSprite`（线性过滤、非抗锯齿画笔）。
fn treat_as_sprite(m: &Mat, width: usize, height: usize) -> bool {
    let kind = m.kind();
    if kind & !(SCALE_MASK | TRANSLATE_MASK) != 0 {
        return false;
    }
    // 线性过滤时次像素平移不贴整（b/41322892）。
    if m.tx != (m.tx as i32) as f32 || m.ty != (m.ty as i32) as f32 {
        return false;
    }
    if kind & !TRANSLATE_MASK == 0 {
        return true;
    }
    if m.sx < 0. || m.sy < 0. {
        return false;
    }
    let dst = m.map_rect([0., 0., width as f32, height as f32]);
    let (ix, iy) = (round2int(m.tx), round2int(m.ty));
    let isrc = [ix, iy, ix + width as i32, iy + height as i32];
    let idst = [
        round2int(dst[0]),
        round2int(dst[1]),
        round2int(dst[2]),
        round2int(dst[3]),
    ];
    isrc == idst
}

/// 精灵拷贝：源图按 `round(平移)` 整像素贴入（`Sprite_D32_S32`，透明底上 SrcOver 即拷贝）。
fn sprite(src: &Raster, m: &Mat, out: &mut [u8], width: usize, clip: IRect) {
    let (ix, iy) = (round2int(m.tx), round2int(m.ty));
    let rect = [ix, iy, ix + src.width as i32, iy + src.height as i32];
    let Some([l, t, r, b]) = intersect(rect, clip) else {
        return;
    };
    for y in t..b {
        for x in l..r {
            let texel = src.texel((x - ix) as usize, (y - iy) as usize);
            let i = (y as usize * width + x as usize) * 4;
            out[i..i + 4].copy_from_slice(texel);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// mipmap（SkMipmapAccessor + SkMipmapHQDownSampler）
// ---------------------------------------------------------------------------------------------

/// `SkMipmap::ComputeLevel`：取两轴较小的缩放，`max(-log2(scale) - 0.5, 0)`；放大或无效时 -1。
fn compute_level(sx: f32, sy: f32) -> f32 {
    let scale = if sy < sx { sy } else { sx };
    if scale >= 1. || scale <= 0. || !scale.is_finite() {
        return -1.;
    }
    // SkScalarLog2 是 C 库 log2f：用与参考端 glibc 2.43 逐位相同的移植。
    let level = (-fl_blur::glibc_mathf::log2f(scale) - 0.5).max(0.);
    if level.is_finite() {
        level
    } else {
        -1.
    }
}

/// `SkMipmap::ComputeLevelCount`：最长边有效位数减 1。
fn level_count(width: usize, height: usize) -> usize {
    let largest = width.max(height);
    if largest < 2 {
        return 0;
    }
    (usize::BITS - largest.leading_zeros()) as usize - 1
}

/// `SkMipmapAccessor`（最近 mip 模式）：返回所选层（`None` 为原图）与 `fUpperInv`
/// （层尺寸 / 原图尺寸的缩放）。
fn mip_level(src: &Raster, inv: &Mat) -> (Option<Raster>, Mat) {
    let mut level = 0.;
    if let Some((sx, sy)) = inv.decompose_scale() {
        level = compute_level(1. / sx, 1. / sy);
        if level <= 0. {
            level = 0.;
        }
    }
    let level_num = round2int(level);
    if level_num <= 0 {
        return (None, Mat::IDENTITY);
    }
    // `try_load_mips` → `SkMipmap::Build`：1×1 的图不建；`getLevel(levelNum - 1)` 越界时用原图。
    let index = level_num as usize - 1;
    if (src.width <= 1 && src.height <= 1) || index >= level_count(src.width, src.height) {
        return (None, Mat::IDENTITY);
    }
    let mut current = downsample(src);
    for _ in 0..index {
        current = downsample(&current);
    }
    let upper_inv = Mat::scale(
        current.width as f32 / src.width as f32,
        current.height as f32 / src.height as f32,
    );
    (Some(current), upper_inv)
}

/// 一条边的下采样抽头：长度 1 → [1]，偶数 → [1, 1]，奇数 → [1, 2, 1]；返回 (权重, 右移位数)。
fn taps(len: usize) -> (&'static [u32], u32) {
    if len == 1 {
        (&[1], 0)
    } else if len % 2 == 0 {
        (&[1, 1], 1)
    } else {
        (&[1, 2, 1], 2)
    }
}

/// `HQDownSampler::buildLevel`：尺寸 `max(1, n >> 1)`，每个目标像素从 `(2x, 2y)` 起按两轴抽头
/// 整数加权求和后右移截断（`downsample_{1,2,3}_{1,2,3}`，各通道独立）。
fn downsample(src: &Raster) -> Raster {
    let width = (src.width >> 1).max(1);
    let height = (src.height >> 1).max(1);
    let (wx, shift_x) = taps(src.width);
    let (wy, shift_y) = taps(src.height);
    let mut pixels = vec![0_u8; width * height * src.bpp];
    for (index, dst) in pixels.chunks_exact_mut(src.bpp).enumerate() {
        let (x, y) = (index % width, index / width);
        for (ch, slot) in dst.iter_mut().enumerate() {
            let mut sum = 0_u32;
            for (j, &weight_y) in wy.iter().enumerate() {
                for (i, &weight_x) in wx.iter().enumerate() {
                    let texel = src.texel(2 * x + i, 2 * y + j);
                    sum += weight_x * weight_y * u32::from(texel[ch]);
                }
            }
            *slot = (sum >> (shift_x + shift_y)) as u8;
        }
    }
    Raster {
        width,
        height,
        bpp: src.bpp,
        pixels,
    }
}

// ---------------------------------------------------------------------------------------------
// 路径 2：SkBitmapProcState 旧式着色器（N32、缩放平移）
// ---------------------------------------------------------------------------------------------

/// `legacy_shader_can_handle`：x86 只有缩放平移版的双线性采样，且逆矩阵映射设备坐标不能越出
/// 32.32 定点的安全范围。
fn legacy_shader_can_handle(inv: &Mat) -> bool {
    if !inv.is_scale_translate() {
        return false;
    }
    let r = inv.map_rect([0., 0., 32767., 32767.]);
    let limit = i32::MAX as f32 * 0.25;
    r[0] >= -limit && r[1] >= -limit && r[2] <= limit && r[3] <= limit
}

/// `just_trans_integral`：只有平移且平移离整数不超过 1/256。
fn just_trans_integral(m: &Mat) -> bool {
    let tol = 1. / 256.;
    m.kind() <= TRANSLATE_MASK
        && (m.tx - round_to_scalar(m.tx)).abs() <= tol
        && (m.ty - round_to_scalar(m.ty)).abs() <= tol
}

/// `just_trans_general`：缩放离 1 不超过 1/32768。
fn just_trans_general(m: &Mat) -> bool {
    let tol = 1. / 32768.;
    (m.sx - 1.).abs() <= tol && (m.sy - 1.).abs() <= tol
}

/// `SkBitmapProcStateAutoMapper`：像素中心映射到源图后减去偏置，得 32.32 定点坐标。
fn auto_map(inv: &Mat, x: i32, y: i32, bias: i32) -> (i64, i64) {
    let (px, py) = inv.map_point(x as f32 + 0.5, y as f32 + 0.5);
    let bias = (i64::from(bias) << 16) as u64;
    (
        (to_fixed3232(px) as u64).wrapping_sub(bias) as i64,
        (to_fixed3232(py) as u64).wrapping_sub(bias) as i64,
    )
}

/// `sk_fixed3232_saturate2fixed`。
fn saturate2fixed(mut x: i64) -> i32 {
    if (x >> 32) >= i64::from(i16::MAX) {
        x = i64::from(i16::MAX) << 32;
    }
    if (x >> 32) <= i64::from(i16::MIN) {
        x = i64::from(i16::MIN) << 32;
    }
    (x >> 16) as i32
}

/// `pack<clamp, extract_low_bits_clamp_clamp>`：14 位低坐标、4 位权重、14 位高坐标。
fn pack_clamp(f: i32, max: i32) -> (usize, usize, u32) {
    let lo = (f >> 16).clamp(0, max);
    let weight = ((f >> 12) & 0xf) as u32;
    let hi = (f.wrapping_add(1 << 16) >> 16).clamp(0, max);
    (lo as usize, hi as usize, weight)
}

/// `SkBitmapProcState::init` + `chooseProcs` + 着色（透明底上 SrcOver 即写入）。
fn legacy_bitmap_proc(level: &Raster, inv: &Mat, fill: IRect, out: &mut [u8], width: usize) {
    let mut inv = *inv;
    let mut integral = just_trans_integral(&inv);
    if !integral {
        // 夹取模式不做 `PostIDiv`。近乎无缩放时改成纯平移。
        if inv.kind() & !TRANSLATE_MASK == SCALE_MASK {
            if let Some(forward) = inv.invert() {
                if just_trans_general(&forward) {
                    inv = Mat::translate(-forward.tx, -forward.ty);
                }
            }
        }
        integral = just_trans_integral(&inv);
    }
    // `valid_for_filtering`：宽高须能放进 14 位。
    let bilerp = (level.width | level.height) & !0x3fff == 0 && !integral;
    let max_x = level.width as i32 - 1;
    let max_y = level.height as i32 - 1;
    let dx = to_fixed3232(inv.sx);
    let [left, top, right, bottom] = fill;
    for y in top..bottom {
        let row = &mut out[(y as usize * width) * 4..(y as usize + 1) * width * 4];
        if !bilerp {
            // `Clamp_S32_opaque_D32_nofilter_DX_shaderproc`：偏置 1/65536 让恰在整数处的采样取左上。
            let (mut fx, fy) = auto_map(&inv, left, y, 1);
            let sy = ((fy >> 32) as i32).clamp(0, max_y) as usize;
            for x in left..right {
                let sx = ((fx >> 32) as i32).clamp(0, max_x) as usize;
                let i = x as usize * 4;
                row[i..i + 4].copy_from_slice(level.texel(sx, sy));
                fx = fx.wrapping_add(dx);
            }
            continue;
        }
        // `shadeSpan` 每次最多处理 127 个像素（128 个 uint32 的坐标缓冲），每段重新映射起点。
        let mut x = left;
        while x < right {
            let n = (right - x).min(127);
            let (mut fx, fy) = auto_map(&inv, x, y, 1 << 15);
            let (y0, y1, wy) = pack_clamp(saturate2fixed(fy), max_y);
            for i in 0..n {
                let (x0, x1, wx) = pack_clamp(saturate2fixed(fx), max_x);
                let (a00, a01) = (level.texel(x0, y0), level.texel(x1, y0));
                let (a10, a11) = (level.texel(x0, y1), level.texel(x1, y1));
                let o = (x + i) as usize * 4;
                for (ch, slot) in row[o..o + 4].iter_mut().enumerate() {
                    // `S32_alpha_D32_filter_DX`：16×16 权重，总和 256，右移 8 位截断。
                    let sum = u32::from(a00[ch]) * (16 - wx) * (16 - wy)
                        + u32::from(a01[ch]) * wx * (16 - wy)
                        + u32::from(a10[ch]) * (16 - wx) * wy
                        + u32::from(a11[ch]) * wx * wy;
                    *slot = (sum >> 8) as u8;
                }
                fx = fx.wrapping_add(dx);
            }
            x += n;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 路径 3：光栅管线 lowp bilerp_clamp_8888（N32、旋转）
// ---------------------------------------------------------------------------------------------

/// lowp 的矩阵阶段：`mad(f, m, a) = a + f·m`（不融合）。
fn lowp_matrix(m: &Mat, x: f32, y: f32) -> (f32, f32) {
    let kind = m.kind();
    if kind == 0 {
        (x, y)
    } else if kind == TRANSLATE_MASK {
        (x + m.tx, y + m.ty)
    } else if kind & AFFINE_MASK == 0 {
        (m.tx + x * m.sx, m.ty + y * m.sy)
    } else {
        ((m.tx + y * m.kx) + x * m.sx, (m.ty + y * m.sy) + x * m.ky)
    }
}

/// `scaled_mult`（x86 `mulhrs`）：Q15 乘法，`(a·b + 2^14) >> 15`。
fn scaled_mult(a: i16, b: i16) -> i16 {
    ((i32::from(a) * i32::from(b) + (1 << 14)) >> 15) as i16
}

fn lerp_x(left: u16, right: u16, t: i16) -> u16 {
    let width = (right.wrapping_sub(left) as i16).wrapping_shl(7);
    let middle = right.wrapping_add(left).wrapping_shl(7);
    let v2 = middle
        .wrapping_add(scaled_mult(t, width) as u16)
        .wrapping_add(1);
    v2 >> 1
}

fn lerp_y(top: u16, bottom: u16, t: i16) -> u16 {
    let width = (bottom as i16).wrapping_sub(top as i16);
    let middle = bottom.wrapping_add(top);
    let blend = middle
        .wrapping_add(scaled_mult(t, width) as u16)
        .wrapping_add(0x80);
    blend >> 8
}

/// 坐标量化：`floor(65536·v + 0.5) - 32768`，得 16.16 定点的左上采样点。
fn quantize(v: f32) -> i32 {
    (libm::floorf(65536. * v + 0.5) as i32).wrapping_sub(32768)
}

fn lowp_bilerp_8888(level: &Raster, inv: &Mat, fill: IRect, out: &mut [u8], width: usize) {
    let w = level.width as i32 - 1;
    let h = level.height as i32 - 1;
    let [left, top, right, bottom] = fill;
    for y in top..bottom {
        for x in left..right {
            let (u, v) = lowp_matrix(inv, x as f32 + 0.5, y as f32 + 0.5);
            let (qx, qy) = (quantize(u), quantize(v));
            let (sx, sy) = (qx >> 16, qy >> 16);
            let tx = (qx ^ 0x8000) as i16;
            let ty = (qy ^ 0x8000) as i16;
            let ax0 = sx.clamp(0, w) as usize;
            let ax1 = sx.wrapping_add(1).clamp(0, w) as usize;
            let ay0 = sy.clamp(0, h) as usize;
            let ay1 = sy.wrapping_add(1).clamp(0, h) as usize;
            let (tl, tr) = (level.texel(ax0, ay0), level.texel(ax1, ay0));
            let (bl, br) = (level.texel(ax0, ay1), level.texel(ax1, ay1));
            let o = (y as usize * width + x as usize) * 4;
            for (ch, slot) in out[o..o + 4].iter_mut().enumerate() {
                let upper = lerp_x(u16::from(tl[ch]), u16::from(tr[ch]), tx);
                let lower = lerp_x(u16::from(bl[ch]), u16::from(br[ch]), tx);
                *slot = lerp_y(upper, lower, ty) as u8;
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// 路径 4：光栅管线 highp 通用双线性（A8）
// ---------------------------------------------------------------------------------------------

/// highp 的矩阵阶段（`mad` 按全仓统一的光栅流水线档位，见 `fl_blur::pipeline`）。
fn highp_matrix(m: &Mat, x: f32, y: f32) -> (f32, f32) {
    let kind = m.kind();
    if kind == 0 {
        (x, y)
    } else if kind == TRANSLATE_MASK {
        (x + m.tx, y + m.ty)
    } else if kind & AFFINE_MASK == 0 {
        (mad(x, m.sx, m.tx), mad(y, m.sy, m.ty))
    } else {
        (
            mad(x, m.sx, mad(y, m.kx, m.tx)),
            mad(x, m.ky, mad(y, m.sy, m.ty)),
        )
    }
}

/// `ix_and_ptr`：夹到 (0, limit) 开区间（`clamp_ex`），最近邻时整数坐标再退一个 ulp 取左上，截断取整。
fn gather_index(v: f32, limit: usize, round_down: bool) -> usize {
    let hi = f32::from_bits((limit as f32).to_bits() - 1);
    let mut v = v.max(f32::MIN_POSITIVE).min(hi);
    if round_down {
        v = f32::from_bits(v.to_bits() - 1);
    }
    v as usize
}

fn highp_alpha(level: &Raster, inv: &Mat, fill: IRect, out: &mut [u8], width: usize) {
    // `tweak_sampling`：逆矩阵是整数平移时双线性等于最近邻。
    let nearest =
        inv.is_translate() && inv.tx == (inv.tx as i32) as f32 && inv.ty == (inv.ty as i32) as f32;
    let from_byte = |b: u8| f32::from(b) * (1. / 255.);
    let [left, top, right, bottom] = fill;
    for y in top..bottom {
        for x in left..right {
            let (u, v) = highp_matrix(inv, x as f32 + 0.5, y as f32 + 0.5);
            let a = if nearest {
                let sx = gather_index(u, level.width, true);
                let sy = gather_index(v, level.height, true);
                from_byte(level.texel(sx, sy)[0])
            } else {
                // `bilinear_setup`：fx = fract(u + 0.5)；四个采样按 (−,−) (+,−) (−,+) (+,+) 累加。
                let fract = |t: f32| t - libm::floorf(t);
                let (fx, fy) = (fract(u + 0.5), fract(v + 0.5));
                let mut acc = 0_f32;
                for (oy, wy) in [(-0.5_f32, 1. - fy), (0.5, fy)] {
                    for (ox, wx) in [(-0.5_f32, 1. - fx), (0.5, fx)] {
                        let sx = gather_index(u + ox, level.width, false);
                        let sy = gather_index(v + oy, level.height, false);
                        // 乘加按全仓统一的光栅流水线档位（fl_blur::pipeline，docs/conformance.md）。
                        acc = mad(wx * wy, from_byte(level.texel(sx, sy)[0]), acc);
                    }
                }
                acc
            };
            // SrcOver 到清零目标（`mad(0, 1 - a, a)`），`store_a8`：`round(min(max(0, a·255), 255))`，
            // HSW 的 `cvtps` 四舍六入五取偶。
            let scaled = (a * 255.).clamp(0., 255.);
            out[y as usize * width + x as usize] = libm::rintf(scaled) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(pixels: &[[u8; 4]], width: usize) -> Raster {
        Raster {
            width,
            height: pixels.len() / width,
            bpp: 4,
            pixels: pixels.concat(),
        }
    }

    #[test]
    fn odd_edges_use_one_two_one_taps() {
        // 3×2：横向 1-2-1、纵向盒式，(0+20+20+30+80+50) >> 3 = 25。
        let src = Raster {
            width: 3,
            height: 2,
            bpp: 1,
            pixels: vec![0, 10, 20, 30, 40, 50],
        };
        let level = downsample(&src);
        assert_eq!((level.width, level.height), (1, 1));
        assert_eq!(level.pixels, vec![25]);
    }

    #[test]
    fn mip_level_rounds_minus_half_bias() {
        let src = Raster {
            width: 8,
            height: 8,
            bpp: 1,
            pixels: vec![0; 64],
        };
        // 缩小 4 倍：-log2(1/4) - 0.5 = 1.5 → 2，即第 2 层（2×2）。
        let (level, upper) = mip_level(&src, &Mat::scale(4., 4.));
        let level = level.unwrap();
        assert_eq!((level.width, level.height), (2, 2));
        assert_eq!(upper, Mat::scale(0.25, 0.25));
        // 缩小 3 倍：1.085 → 1（4×4）；放大不取 mip。
        let (level, _) = mip_level(&src, &Mat::scale(3., 3.));
        assert_eq!(level.unwrap().width, 4);
        assert!(mip_level(&src, &Mat::scale(0.5, 0.5)).0.is_none());
    }

    #[test]
    fn legacy_bilerp_uses_four_bit_weights() {
        // 黑白两像素横向放大 2 倍：权重 12/16 与 4/16，(255·64) >> 8 = 63。
        let src = rgba(&[[0, 0, 0, 255], [255, 255, 255, 255]], 2);
        let out = draw_image(&src, &Mat::scale(2., 1.), 4, 1);
        let red: Vec<u8> = out.chunks(4).map(|p| p[0]).collect();
        assert_eq!(red, vec![0, 63, 191, 255]);
        assert!(out.chunks(4).all(|p| p[3] == 255));
    }

    #[test]
    fn highp_alpha_rounds_half_even_after_float_lerp() {
        // 同样的放大在 A8 上走浮点双线性：0.25·255 = 63.75 → 64。
        let src = Raster {
            width: 2,
            height: 1,
            bpp: 1,
            pixels: vec![0, 255],
        };
        let out = draw_image(&src, &Mat::scale(2., 1.), 4, 1);
        assert_eq!(out, vec![0, 64, 191, 255]);
    }

    #[test]
    fn integer_translate_copies() {
        let src = rgba(&[[10, 20, 30, 40]], 1);
        let out = draw_image(&src, &Mat::translate(1., 0.), 3, 1);
        assert_eq!(out, vec![0, 0, 0, 0, 10, 20, 30, 40, 0, 0, 0, 0]);
        let alpha = Raster {
            width: 2,
            height: 1,
            bpp: 1,
            pixels: vec![7, 9],
        };
        assert_eq!(
            draw_image(&alpha, &Mat::translate(1., 0.), 3, 1),
            vec![0, 7, 9]
        );
    }

    #[test]
    fn quarter_turn_samples_texel_centres_exactly() {
        // 图像 x 轴转到设备 y 轴：x' = 1 - y，y' = x。lowp 在像素中心采样，插值退化为拷贝。
        let src = rgba(&[[200, 100, 50, 255], [0, 80, 160, 240]], 2);
        let m = Mat {
            sx: 0.,
            kx: -1.,
            tx: 1.,
            ky: 1.,
            sy: 0.,
            ty: 0.,
        };
        let out = draw_image(&src, &m, 1, 2);
        assert_eq!(out, vec![200, 100, 50, 255, 0, 80, 160, 240]);
    }

    #[test]
    fn metrics_bounds_follow_strike_scale() {
        // 20 ppem 的 20×20 图画到 10 ppem：缩放 0.5，图内偏移 y = 10 → 顶边 -5。
        let metrics = Metrics {
            inner_bearing_y: 10.,
            ppem_y: 20.,
            ..Metrics::default()
        };
        let glyph = BitmapGlyph {
            pixels: Pixels::Alpha {
                data: vec![255; 400],
                width: 20,
                height: 20,
            },
            metrics,
        };
        assert_eq!(top(&glyph, 10., 1000), Some(-5.));
        let image = render(&glyph, 10., 1000, [1., 0., 0., 1.], [0., 0.]).unwrap();
        assert_eq!(
            (
                image.left,
                image.top,
                image.width,
                image.pixels.len() / image.width
            ),
            (0, -5, 10, 10)
        );
        assert!(!image.argb);
        assert!(image.pixels.iter().all(|&a| a == 255));
    }
}
