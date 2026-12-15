//! 图像模糊在 σ > 135 时的缩放路径：`skif::FilterResult::Builder::blur` → `FilterResult::rescale`
//! → `Raster8888BlurAlgorithm` → 绘制时放大（Skia chrome/m158 `src/core/SkImageFilterTypes.cpp`）。
//!
//! `Raster8888BlurAlgorithm::maxSigma()` 是 135（窗口 `BoxBlurWindow(135) = 254 < 255`），`Builder::blur`
//! 对超出的轴取缩放倍数 `s = 135 / σ`，交给 `rescale` 逐步缩小：
//!
//! 1. 步数 `downscale_step_count(s) = NextLog2(ceil(1/s))`，最后一步若已接近恒等（单步时
//!    ≥ 1 − 1e-3，多步时 ≥ 0.9）则少走一步；前面每步缩 1/2，最后一步缩到恰好 `s`
//!    （decal 不推迟周期平铺，`allowOverscaling` 被改为 false）。
//! 2. 每步以当前浮点边界的中心为原点缩放（`scale_about_center`），像素边界向外取整（带 1e-3 容差），
//!    在四周多 1 像素透明边的图层上用 kSrc 画一个带图像着色器的矩形。着色器由
//!    `getAnalyzedShaderView` 按 `analyzeBounds` 选：采样会越出子集且该边不是存储边时取
//!    「外扩 1 像素透明边 + kClamp」；否则覆盖目标就 kClamp、不覆盖就 kDecal。kClamp 的双线性走
//!    `bilerp_clamp_8888(_uniform_y)` 快路径，整条流水线落在 lowp（16 位定点插值）；kDecal 走
//!    highp 通用双线性（`bilinear_nx/px/ny/py` + `accumulate`，乘加按 [`crate::pipeline`] 融合）。
//! 3. 低分辨率图上 σ' = min(σ / 实际缩放, 135)，照常用三次盒式模糊，输出区比所需多 1 像素，
//!    结果去掉这 1 像素后带一个放大变换。
//! 4. 放大发生在结果被画出时（`FilterResult::draw` → `drawSpecial` → `skcpu::Draw::drawBitmap`）：
//!    抗锯齿地画图像边界经变换后的矩形（`SkScan::AntiFillRect`，24.8 定点覆盖率），着色器是子集上的
//!    kClamp 双线性（lowp），覆盖率经 `scale_1_float` 乘上。
//!
//! 本模块按上述顺序逐位移植，输出放大后的采样值与覆盖率，调用方可在两者之间插入
//! 颜色滤镜（如投影的 SrcIn 着色），与 Skia 流水线里「着色器 → 颜色滤镜 → 覆盖率」的顺序一致。
//!
//! 未移植的分支（Blink 的 CPU 光栅不会走到，或已由调用方排除）：周期平铺（kRepeat / kMirror，
//! `backdrop-filter` 的镜像边缘）的推迟平铺与边框补画、带颜色滤镜的 `cfBorder`、透视与斜切变换、
//! 坐标超出 2²² 的安全范围检查。
use alloc::vec;
use alloc::vec::Vec;

use crate::image;
use crate::pipeline::{lowp_mad, mad, to_unorm};

/// `Raster8888BlurAlgorithm::maxSigma()`。
pub const MAX_SIGMA: f32 = 135.0;
/// `skif` 的 `kRoundEpsilon`。
const ROUND_EPSILON: f32 = 1e-3;
/// `downscale_step_count` 的两个收尾阈值。
const MULTI_PASS_LIMIT: f32 = 0.9;
const NEAR_IDENTITY_LIMIT: f32 = 1.0 - ROUND_EPSILON;
/// `SK_MaxS32FitsInFloat`。
const MAX_S32_FITS_IN_FLOAT: f32 = 2_147_483_520.0;

/// `sk_float_saturate2int`。
fn saturate2int(x: f32) -> i32 {
    if x.is_nan() {
        return MAX_S32_FITS_IN_FLOAT as i32;
    }
    x.clamp(-MAX_S32_FITS_IN_FLOAT, MAX_S32_FITS_IN_FLOAT) as i32
}

/// `sk_double_saturate2int`。
fn saturate2int_f64(x: f64) -> i32 {
    if x.is_nan() {
        return i32::MAX;
    }
    x.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// 整数矩形（`SkIRect`），左、上闭，右、下开。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl IRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub fn is_empty(&self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }

    /// `SkIRect::intersect`：不相交时返回 `None`。
    pub fn intersect(&self, other: &IRect) -> Option<IRect> {
        let r = IRect::new(
            self.left.max(other.left),
            self.top.max(other.top),
            self.right.min(other.right),
            self.bottom.min(other.bottom),
        );
        (!r.is_empty() && !self.is_empty() && !other.is_empty()).then_some(r)
    }

    pub fn outset(&self, dx: i32, dy: i32) -> IRect {
        IRect::new(
            self.left.saturating_sub(dx),
            self.top.saturating_sub(dy),
            self.right.saturating_add(dx),
            self.bottom.saturating_add(dy),
        )
    }

    fn to_rect(self) -> Rect {
        Rect {
            l: self.left as f32,
            t: self.top as f32,
            r: self.right as f32,
            b: self.bottom as f32,
        }
    }
}

/// 浮点矩形（`SkRect`）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    l: f32,
    t: f32,
    r: f32,
    b: f32,
}

impl Rect {
    fn width(&self) -> f32 {
        self.r - self.l
    }

    fn height(&self) -> f32 {
        self.b - self.t
    }

    fn is_empty(&self) -> bool {
        // SkRect::isEmpty：!(l < r && t < b)，NaN 也算空。
        !(self.l < self.r && self.t < self.b)
    }

    /// `skif::RoundOut`：先各边内缩 1e-3，再 `SkRect::roundOut`（floor / ceil 后饱和取整）。
    fn round_out(&self) -> IRect {
        IRect::new(
            saturate2int(libm::floorf(self.l + ROUND_EPSILON)),
            saturate2int(libm::floorf(self.t + ROUND_EPSILON)),
            saturate2int(libm::ceilf(self.r - ROUND_EPSILON)),
            saturate2int(libm::ceilf(self.b - ROUND_EPSILON)),
        )
    }
}

/// 只含缩放与平移的 `SkMatrix`（本路径上所有矩阵都是这一类）。
#[derive(Clone, Copy, Debug, PartialEq)]
struct Matrix {
    sx: f32,
    sy: f32,
    tx: f32,
    ty: f32,
}

impl Matrix {
    const IDENTITY: Matrix = Matrix {
        sx: 1.0,
        sy: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    fn translate(tx: f32, ty: f32) -> Matrix {
        Matrix {
            sx: 1.0,
            sy: 1.0,
            tx,
            ty,
        }
    }

    /// `SkMatrix::setConcat(a, b)`（缩放平移分支）：`a·b`，先作用 `b`。
    fn concat(a: Matrix, b: Matrix) -> Matrix {
        Matrix {
            sx: a.sx * b.sx,
            sy: a.sy * b.sy,
            tx: a.sx * b.tx + a.tx,
            ty: a.sy * b.ty + a.ty,
        }
    }

    /// `SkMatrix::invert`（缩放平移分支）：`1/s` 与 `-t·(1/s)`。
    fn invert(&self) -> Option<Matrix> {
        let isx = 1.0 / self.sx;
        let isy = 1.0 / self.sy;
        if !isx.is_finite() || !isy.is_finite() {
            return None;
        }
        let itx = -self.tx * isx;
        let ity = -self.ty * isy;
        if !itx.is_finite() || !ity.is_finite() {
            return None;
        }
        Some(Matrix {
            sx: isx,
            sy: isy,
            tx: itx,
            ty: ity,
        })
    }

    /// `SkMatrix::RectToRectOrIdentity(src, dst)`（kFill）。
    fn rect_to_rect(src: Rect, dst: Rect) -> Matrix {
        if src.is_empty() {
            return Matrix::IDENTITY;
        }
        let sx = dst.width() / src.width();
        let sy = dst.height() / src.height();
        Matrix {
            sx,
            sy,
            tx: dst.l - src.l * sx,
            ty: dst.t - src.t * sy,
        }
    }

    /// `SkMatrix::mapRectScaleTranslate`：`x·s + t`（两次舍入）后排序。
    fn map_rect(&self, r: Rect) -> Rect {
        let (l, rr) = (r.l * self.sx + self.tx, r.r * self.sx + self.tx);
        let (t, b) = (r.t * self.sy + self.ty, r.b * self.sy + self.ty);
        Rect {
            l: l.min(rr),
            t: t.min(b),
            r: l.max(rr),
            b: t.max(b),
        }
    }

    /// `LayerSpace<SkMatrix>::inverseMapRect(SkIRect)` 的缩放平移特化：按 f64 求逆映射，
    /// 带 1e-3 容差向外取整。
    fn inverse_map_irect(&self, r: IRect) -> Option<IRect> {
        if r.is_empty() {
            return Some(IRect::new(0, 0, 0, 0));
        }
        if self.sx == 0.0 || self.sy == 0.0 {
            return None;
        }
        let (sx, sy, tx, ty) = (
            f64::from(self.sx),
            f64::from(self.sy),
            f64::from(self.tx),
            f64::from(self.ty),
        );
        let l = (f64::from(r.left) - tx) / sx;
        let rr = (f64::from(r.right) - tx) / sx;
        let t = (f64::from(r.top) - ty) / sy;
        let b = (f64::from(r.bottom) - ty) / sy;
        let eps = f64::from(ROUND_EPSILON);
        Some(IRect::new(
            saturate2int_f64(libm::floor(l.min(rr) + eps)),
            saturate2int_f64(libm::floor(t.min(b) + eps)),
            saturate2int_f64(libm::ceil(l.max(rr) - eps)),
            saturate2int_f64(libm::ceil(t.max(b) - eps)),
        ))
    }

    /// `Mapping::map<SkIRect>` 的缩放平移特化。
    fn map_irect(&self, r: IRect) -> IRect {
        if r.is_empty() {
            return IRect::new(0, 0, 0, 0);
        }
        let (sx, sy, tx, ty) = (
            f64::from(self.sx),
            f64::from(self.sy),
            f64::from(self.tx),
            f64::from(self.ty),
        );
        let l = sx * f64::from(r.left) + tx;
        let rr = sx * f64::from(r.right) + tx;
        let t = sy * f64::from(r.top) + ty;
        let b = sy * f64::from(r.bottom) + ty;
        let eps = f64::from(ROUND_EPSILON);
        IRect::new(
            saturate2int_f64(libm::floor(l.min(rr) + eps)),
            saturate2int_f64(libm::floor(t.min(b) + eps)),
            saturate2int_f64(libm::ceil(l.max(rr) - eps)),
            saturate2int_f64(libm::ceil(t.max(b) - eps)),
        )
    }

    /// `SkMatrix::getType() <= kTranslate_Mask` 且平移为整数（`tweak_sampling` 的判定）。
    fn is_integer_translate(&self) -> bool {
        self.sx == 1.0
            && self.sy == 1.0
            && self.tx == (self.tx as i32) as f32
            && self.ty == (self.ty as i32) as f32
    }
}

/// `SkNextLog2(n)`：`32 − clz(n − 1)`。
fn next_log2(n: i32) -> i32 {
    32 - (n as u32).wrapping_sub(1).leading_zeros() as i32
}

/// `downscale_step_count`。
fn step_count(scale: f32) -> i32 {
    let mut steps = next_log2(saturate2int(libm::ceilf(1.0 / scale)));
    if steps > 0 {
        let final_step = scale * (1i32 << (steps - 1)) as f32;
        let limit = if steps == 1 {
            NEAR_IDENTITY_LIMIT
        } else {
            MULTI_PASS_LIMIT
        };
        if final_step >= limit {
            steps -= 1;
        }
    }
    steps
}

/// `scale_about_center`：缩放后的矩形以原点为中心（不加回中心），未缩放的轴保持原坐标。
fn scale_about_center(src: Rect, sx: f32, sy: f32) -> Rect {
    let cx = if sx == 1.0 {
        0.0
    } else {
        0.5 * src.l + 0.5 * src.r
    };
    let cy = if sy == 1.0 {
        0.0
    } else {
        0.5 * src.t + 0.5 * src.b
    };
    Rect {
        l: (src.l - cx) * sx,
        t: (src.t - cy) * sy,
        r: (src.r - cx) * sx,
        b: (src.b - cy) * sy,
    }
}

/// `LayerSpace<SkSize>::ceil()`：`ceil(v − 1e-3)`。
fn ceil_size(v: f32) -> i32 {
    saturate2int(libm::ceilf(v - ROUND_EPSILON))
}

/// `sk_float_midpoint`：按 f64 求和再折半。
fn midpoint(a: f32, b: f32) -> f32 {
    ((f64::from(a) + f64::from(b)) * 0.5) as f32
}

/// `SkRectPriv::QuadContainsRectMask` 对缩放平移矩阵（w 恒为 1）的逐位移植：
/// 返回 `b`（内缩 `tol`）是否位于 `m·a` 每条边内侧，顺序为上、右、下、左。
fn quad_contains_rect_mask(m: Matrix, a: Rect, b: Rect, tol: f32) -> [bool; 4] {
    if a.is_empty() {
        return [false; 4];
    }
    if !(b.l.is_finite() && b.t.is_finite() && b.r.is_finite() && b.b.is_finite()) {
        return [false; 4];
    }
    let ax = [a.l, a.r, a.r, a.l];
    let ay = [a.t, a.t, a.b, a.b];
    // m 的第 3 行为 (0, 0, 0, 1)：maw = 0·ax + 0·ay + 1 = 1。
    let maw = [1.0f32; 4];
    let (m00, m01, m03) = (m.sx, 0.0f32, m.tx);
    let (m10, m11, m13) = (0.0f32, m.sy, m.ty);
    let mut cx = midpoint(b.l, b.r);
    let mut cy = midpoint(b.t, b.b);
    let px: [f32; 4] = core::array::from_fn(|i| (m00 * ax[i] + m01 * ay[i] + m03) / maw[i]);
    let py: [f32; 4] = core::array::from_fn(|i| (m10 * ax[i] + m11 * ay[i] + m13) / maw[i]);
    if px.iter().all(|v| v.is_finite()) {
        let lo = px.iter().copied().fold(f32::INFINITY, f32::min);
        let hi = px.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        cx = cx.max(lo).min(hi);
    }
    if py.iter().all(|v| v.is_finite()) {
        let lo = py.iter().copied().fold(f32::INFINITY, f32::min);
        let hi = py.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        cy = cy.max(lo).min(hi);
    }
    // std::round：中点远离 0。
    let ox = libm::roundf(cx);
    let oy = libm::roundf(cy);
    let max: [f32; 4] =
        core::array::from_fn(|i| (m00 - ox * 0.0) * ax[i] + (m01 - ox * 0.0) * ay[i] + (m03 - ox));
    let may: [f32; 4] =
        core::array::from_fn(|i| (m10 - oy * 0.0) * ax[i] + (m11 - oy * 0.0) * ay[i] + (m13 - oy));
    let next = |i: usize| (i + 1) % 4;
    let la: [f32; 4] = core::array::from_fn(|i| may[i] * maw[next(i)] - maw[i] * may[next(i)]);
    let lb: [f32; 4] = core::array::from_fn(|i| maw[i] * max[next(i)] - max[i] * maw[next(i)]);
    let lc: [f32; 4] = core::array::from_fn(|i| max[i] * may[next(i)] - may[i] * max[next(i)]);
    let sign = if la[0] * lb[1] - lb[0] * la[1] < 0.0 {
        -1.0f32
    } else {
        1.0
    };
    let (bl, bt, br, bb) = (
        (b.l - ox) + tol,
        (b.t - oy) + tol,
        (b.r - ox) - tol,
        (b.b - oy) - tol,
    );
    core::array::from_fn(|i| {
        let d = |x: f32, y: f32| sign * (la[i] * x + lb[i] * y + lc[i]);
        d(bl, bt) >= 0.0 && d(br, bt) >= 0.0 && d(br, bb) >= 0.0 && d(bl, bb) >= 0.0
    })
}

/// 图层像素：内容覆盖图像像素空间的 `[0, w) × [0, h)`，`origin` 是它在图层空间的左上角。
struct Image {
    width: usize,
    height: usize,
    channels: usize,
    pixels: Vec<u8>,
    origin: [i32; 2],
    /// `PixelBoundary::kTransparent`：存储比内容四周各多 1 像素透明边（`AutoSurface` 的 padding），
    /// 内容是存储的子集；否则（`kUnknown`）内容就是整个存储。
    padded: bool,
}

impl Image {
    fn transform(&self) -> Matrix {
        Matrix::translate(self.origin[0] as f32, self.origin[1] as f32)
    }

    fn texel(&self, x: i64, y: i64, c: usize) -> u8 {
        if x < 0 || y < 0 || x >= self.width as i64 || y >= self.height as i64 {
            return 0;
        }
        self.pixels[(y as usize * self.width + x as usize) * self.channels + c]
    }
}

/// 着色器的采样方式（`getAnalyzedShaderView` 与 `SkImageShader::appendStages` 的结果）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sampler {
    /// 整数平移：`tweak_sampling` 降为最近邻，逐像素拷贝。
    Nearest,
    /// kClamp 双线性，lowp `bilerp_clamp_8888_uniform_y`。`outset` 为真时采样含 1 像素透明边的存储。
    LowpClamp { outset: bool },
    /// kClamp 双线性但坐标超出 int16：highp `bilerp_clamp_8888_force_highp`。
    HighpClamp { outset: bool },
    /// kDecal 双线性：highp 通用阶段。
    HighpDecal,
}

/// 一个采样源：图像（或含透明边的存储）在图像像素空间的范围与读取方式。
struct Source<'a> {
    image: &'a Image,
    /// 存储相对内容的偏移：外扩时为 1。
    pad: i64,
    width: i64,
    height: i64,
}

impl Source<'_> {
    fn new(image: &Image, outset: bool) -> Source<'_> {
        let pad = i64::from(outset);
        Source {
            image,
            pad,
            width: image.width as i64 + 2 * pad,
            height: image.height as i64 + 2 * pad,
        }
    }

    fn texel(&self, x: i64, y: i64, c: usize) -> u8 {
        self.image.texel(x - self.pad, y - self.pad, c)
    }
}

/// lowp `scaled_mult`（`mulhrs`）：`(a·b + 2¹⁴) >> 15`。
fn scaled_mult(a: i16, b: i16) -> i16 {
    ((i32::from(a) * i32::from(b) + (1 << 14)) >> 15) as i16
}

/// lowp `bilerp_clamp_8888_impl` 的坐标量化：`floor(65536·v + 0.5) − 32768`。
fn quantize(v: f32) -> i32 {
    (libm::floorf(65536.0 * v + 0.5) as i32).wrapping_sub(32768)
}

/// lowp `bilerp_clamp_8888_uniform_y` 的一个通道。
fn lowp_bilerp(src: &Source<'_>, x: f32, y: f32, out: &mut [u8]) {
    let qx = quantize(x);
    let qy = quantize(y);
    let tx = (qx ^ 0x8000) as i16;
    let ty = (qy ^ 0x8000) as i16;
    let (sx, sy) = (i64::from(qx >> 16), i64::from(qy >> 16));
    let clamp = |v: i64, n: i64| v.max(0).min(n - 1);
    let (ax0, ax1) = (clamp(sx, src.width), clamp(sx + 1, src.width));
    let (ay0, ay1) = (clamp(sy, src.height), clamp(sy + 1, src.height));
    let lerp_x = |left: u16, right: u16| -> u16 {
        let width = (right.wrapping_sub(left) as i16).wrapping_shl(7);
        let middle = right.wrapping_add(left).wrapping_shl(7);
        let v2 = middle
            .wrapping_add(scaled_mult(tx, width) as u16)
            .wrapping_add(1);
        v2 >> 1
    };
    let lerp_y = |top: u16, bottom: u16| -> u16 {
        let width = (bottom as i16).wrapping_sub(top as i16);
        let middle = bottom.wrapping_add(top);
        let blend = middle
            .wrapping_add(scaled_mult(ty, width) as u16)
            .wrapping_add(0x80);
        blend >> 8
    };
    for (c, o) in out.iter_mut().enumerate() {
        let t = |xx: i64, yy: i64| u16::from(src.texel(xx, yy, c));
        let top = lerp_x(t(ax0, ay0), t(ax1, ay0));
        let bottom = lerp_x(t(ax0, ay1), t(ax1, ay1));
        *o = lerp_y(top, bottom) as u8;
    }
}

/// highp `clamp_ex(v, limit)` 后截断：`min(max(FLT_MIN, v), limit 的前一个浮点数)`。
fn gather_index(v: f32, limit: i64) -> i64 {
    let inclusive = f32::from_bits((limit as f32).to_bits() - 1);
    // maxps(FLT_MIN, v)：`FLT_MIN > v ? FLT_MIN : v`；minps(·, L)：`· < L ? · : L`。
    let v = if f32::MIN_POSITIVE > v {
        f32::MIN_POSITIVE
    } else {
        v
    };
    let v = if v < inclusive { v } else { inclusive };
    v as i64
}

/// highp `from_8888` 的一个通道：`c · (1/255)`。
fn from_byte(v: u8) -> f32 {
    f32::from(v) * (1.0 / 255.0)
}

/// highp `bilerp_clamp_large`：四个角的面积权重直接相乘累加（`+=` 与 `*` 分开舍入）。
fn highp_bilerp_clamp(src: &Source<'_>, cx: f32, cy: f32, out: &mut [u8]) {
    let fx = {
        let v = cx + 0.5;
        v - libm::floorf(v)
    };
    let fy = {
        let v = cy + 0.5;
        v - libm::floorf(v)
    };
    let mut acc = [0f32; 4];
    for py in [-0.5f32, 0.5] {
        for px in [-0.5f32, 0.5] {
            let ix = gather_index(cx + px, src.width);
            let iy = gather_index(cy + py, src.height);
            let sx = if px > 0.0 { fx } else { 1.0 - fx };
            let sy = if py > 0.0 { fy } else { 1.0 - fy };
            let area = sx * sy;
            for (c, a) in acc.iter_mut().enumerate().take(out.len()) {
                *a += from_byte(src.texel(ix, iy, c)) * area;
            }
        }
    }
    for (o, a) in out.iter_mut().zip(acc) {
        *o = to_unorm(a);
    }
}

/// highp 通用双线性 + `decal_x_and_y`：`bilinear_setup` → 依次 `nx·ny`、`px·ny`、`nx·py`、`px·py`
/// 各采一次并 `accumulate`（`d = mad(scalex·scaley, c, d)`）→ `store_8888`。
fn highp_bilerp_decal(image: &Image, x: f32, y: f32, out: &mut [u8]) {
    let fx = {
        let v = x + 0.5;
        v - libm::floorf(v)
    };
    let fy = {
        let v = y + 0.5;
        v - libm::floorf(v)
    };
    let (w, h) = (image.width as f32, image.height as f32);
    let mut acc = [0f32; 4];
    for (oy, scaley) in [(-0.5f32, 1.0 - fy), (0.5, fy)] {
        for (ox, scalex) in [(-0.5f32, 1.0 - fx), (0.5, fx)] {
            let sxp = x + ox;
            let syp = y + oy;
            // decal 的 inclusiveEdge 对线性采样为 0：`(0 < x < w) | (x == 0)`。
            let inside =
                ((0.0 < sxp && sxp < w) || sxp == 0.0) && ((0.0 < syp && syp < h) || syp == 0.0);
            let ix = gather_index(sxp, image.width as i64);
            let iy = gather_index(syp, image.height as i64);
            let scale = scalex * scaley;
            for (c, a) in acc.iter_mut().enumerate().take(out.len()) {
                let v = if inside {
                    from_byte(image.texel(ix, iy, c))
                } else {
                    0.0
                };
                *a = mad(scale, v, *a);
            }
        }
    }
    for (o, a) in out.iter_mut().zip(acc) {
        *o = to_unorm(a);
    }
}

/// `FilterResult::analyzeBounds`（kRescale）与 `getAnalyzedShaderView` 的取舍：在设备区域 `dst`
/// （图层空间）上采样 `image`，`xform` 是图层空间里的缩放。
fn choose_sampler(image: &Image, xform: Matrix, dst: IRect, total_inverse: Matrix) -> Sampler {
    let net = Matrix::concat(xform, image.transform());
    let image_bounds = Rect {
        l: 0.0,
        t: 0.0,
        r: image.width as f32,
        b: image.height as f32,
    };
    let dst_f = dst.to_rect();
    let covered = quad_contains_rect_mask(net, image_bounds, dst_f, ROUND_EPSILON)
        .iter()
        .all(|&v| v);
    // are_axes_nearly_integer_aligned。
    let near = |a: f32, b: f32| (a - b).abs() <= ROUND_EPSILON;
    // SkScalarRoundToScalar：floor(x + 0.5)。
    let round = |v: f32| libm::floorf(v + 0.5);
    let x_aligned = near(1.0, net.sx) && near(round(net.tx), net.tx);
    let y_aligned = near(1.0, net.sy) && near(round(net.ty), net.ty);
    let mut safe = Rect {
        l: 0.5,
        t: 0.5,
        r: image_bounds.r - 0.5,
        b: image_bounds.b - 0.5,
    };
    if !(x_aligned && y_aligned) {
        let (ex, ey) = (
            if x_aligned { 0.0 } else { ROUND_EPSILON },
            if y_aligned { 0.0 } else { ROUND_EPSILON },
        );
        safe = Rect {
            l: safe.l + ex,
            t: safe.t + ey,
            r: safe.r - ex,
            b: safe.b - ey,
        };
    }
    if image.padded {
        safe = Rect {
            l: safe.l - 1.0,
            t: safe.t - 1.0,
            r: safe.r + 1.0,
            b: safe.b + 1.0,
        };
    }
    let edges = quad_contains_rect_mask(net, safe, dst_f, 0.5 + ROUND_EPSILON);
    // 内容是带透明边的存储的子集时，四条边都不是存储边；否则都是。
    let hw_edge = !image.padded;
    let strict = !edges.iter().all(|&e| e || hw_edge);
    let clamp = if strict && image.padded {
        Some(true)
    } else if covered {
        Some(false)
    } else {
        None
    };
    if total_inverse.is_integer_translate() {
        return Sampler::Nearest;
    }
    match clamp {
        Some(outset) => {
            // shouldUseHighPBilerp：设备范围映射回图像空间超出 int16 时改用 highp。
            let back = total_inverse.map_rect(Rect {
                l: 0.0,
                t: 0.0,
                r: dst.width() as f32 + 2.0,
                b: dst.height() as f32 + 2.0,
            });
            let limit = f32::from(i16::MAX);
            let low = f32::from(i16::MIN);
            if [back.l, back.t, back.r, back.b]
                .iter()
                .any(|v| !v.is_finite() || *v > limit || *v < low)
            {
                Sampler::HighpClamp { outset }
            } else {
                Sampler::LowpClamp { outset }
            }
        }
        None => Sampler::HighpDecal,
    }
}

/// 缩小一步：在 `dst`（外加 1 像素透明边的图层）上用 kSrc 画 `image` 经 `xform` 缩放的结果。
fn draw_step(image: &Image, xform: Matrix, dst: IRect) -> Option<Image> {
    let (w, h) = (dst.width() as usize, dst.height() as usize);
    // AutoSurface：设备原点是外扩 1 像素后的左上角。
    let device = [dst.left - 1, dst.top - 1];
    let ctm = Matrix::concat(
        Matrix::translate(-(device[0] as f32), -(device[1] as f32)),
        xform,
    );
    let probe = Matrix::concat(ctm, image.transform())
        .invert()
        .unwrap_or(Matrix::IDENTITY);
    let sampler = choose_sampler(image, xform, dst, probe);
    // 外扩的存储以 (origin − 1) 为左上角：getAnalyzedShaderView 的 preTranslate(−1, −1)。
    let local = match sampler {
        Sampler::LowpClamp { outset: true } | Sampler::HighpClamp { outset: true } => {
            Matrix::translate((image.origin[0] - 1) as f32, (image.origin[1] - 1) as f32)
        }
        _ => image.transform(),
    };
    let inverse = Matrix::concat(ctm, local).invert()?;
    let channels = image.channels;
    let mut pixels = vec![0u8; w * h * channels];
    let outset = matches!(
        sampler,
        Sampler::LowpClamp { outset: true } | Sampler::HighpClamp { outset: true }
    );
    let src = Source::new(image, outset);
    for row in 0..h {
        // 设备像素中心：seed_shader 的 `dy + 0.5`，再加上透明边的 1 像素。
        let y = (row + 1) as f32 + 0.5;
        for col in 0..w {
            let x = (col + 1) as f32 + 0.5;
            let out = &mut pixels[(row * w + col) * channels..][..channels];
            sample(&src, sampler, inverse, x, y, out);
        }
    }
    Some(Image {
        width: w,
        height: h,
        channels,
        pixels,
        origin: [dst.left, dst.top],
        padded: true,
    })
}

/// 按采样方式取设备像素中心 `(x, y)` 的值。
fn sample(src: &Source<'_>, sampler: Sampler, inverse: Matrix, x: f32, y: f32, out: &mut [u8]) {
    match sampler {
        Sampler::Nearest => {
            // 整数平移下像素中心落在 texel 中心，截断即为所在像素；越界按 decal / 外扩透明边都为 0。
            let ix = libm::floorf(x + inverse.tx) as i64;
            let iy = libm::floorf(y + inverse.ty) as i64;
            for (c, o) in out.iter_mut().enumerate() {
                *o = src.image.texel(ix, iy, c);
            }
        }
        Sampler::LowpClamp { .. } => {
            let sx = lowp_mad(x, inverse.sx, inverse.tx);
            let sy = lowp_mad(y, inverse.sy, inverse.ty);
            lowp_bilerp(src, sx, sy, out);
        }
        Sampler::HighpClamp { .. } => {
            let sx = mad(x, inverse.sx, inverse.tx);
            let sy = mad(y, inverse.sy, inverse.ty);
            highp_bilerp_clamp(src, sx, sy, out);
        }
        Sampler::HighpDecal => {
            let sx = mad(x, inverse.sx, inverse.tx);
            let sy = mad(y, inverse.sy, inverse.ty);
            highp_bilerp_decal(src.image, sx, sy, out);
        }
    }
}

/// 模糊的输入：图层空间 `bounds` 上的交错多通道像素（预乘 RGBA8 为 4 通道，单独的 alpha 为 1 通道；
/// 8888 的四个通道在流水线里互不影响，逐通道结果相同）。`bounds` 是 Skia 的输入图层边界
/// （`FilterResult::layerBounds`），区域外按透明处理。
pub struct Layer<'a> {
    pub pixels: &'a [u8],
    pub bounds: IRect,
    pub channels: usize,
}

/// 放大画回后的结果：`bounds`（调用方给的输出区）上的采样值与覆盖率。
/// 像素最终值是「采样值 → 颜色滤镜（可选）→ [`apply_coverage`]」。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rescaled {
    pub bounds: IRect,
    pub channels: usize,
    pub samples: Vec<u8>,
    /// 0 表示该像素不画；255 表示整像素（不经 `scale_1_float`）。
    pub coverage: Vec<u8>,
}

impl Rescaled {
    /// 覆盖率乘到采样值上，得到画在透明底上的预乘结果（kSrcOver 对透明底即为源）。
    pub fn finish(&self) -> Vec<u8> {
        let mut out = self.samples.clone();
        for (px, &cov) in out.chunks_exact_mut(self.channels).zip(&self.coverage) {
            for v in px {
                *v = apply_coverage(*v, cov);
            }
        }
        out
    }
}

/// lowp `scale_1_float`：覆盖率 `a/255` 经 `from_float` 回到 0..255，再 `div255(v·c)`
/// （x86 的 `div255` 是 `(v + 255) / 256`）。覆盖率为 255 时 Skia 直接 `blitH`，不经这一步。
pub fn apply_coverage(v: u8, coverage: u8) -> u8 {
    match coverage {
        0 => 0,
        255 => v,
        a => {
            let f = f32::from(a) * (1.0 / 255.0);
            let c = (f * 255.0 + 0.5) as u16;
            ((u16::from(v) * c + 255) >> 8) as u8
        }
    }
}

/// `SkScalarToFixed` 再转 24.8（`SkFixedToFDot8`：`(x + 0x80) >> 8`）。
///
/// Skia 里这一步不会溢出：`SkDraw::drawRect` 先查 `SkRectPriv::FitsInFixed(bbox)`（|坐标| ≤ 32767），
/// 不满足就改走 `draw_rect_as_path`，到不了 `AntiFillRect`。本移植还没有那条路径分支，裁剪后坐标
/// 可能超过 32767，`SkFloatToFixed` 饱和到 `SK_MaxS32FitsInFloat` 后再加 0x80 会越过 i32。
/// 这里在 i64 中计算：32767 以内的结果与 Skia 逐位相同，超出时不溢出（结果按饱和值换算）。
fn fdot8(v: f32) -> i32 {
    let fixed = i64::from(saturate2int(v * 65536.0));
    ((fixed + 0x80) >> 8) as i32
}

/// `SkScan::AntiFillRect` 的覆盖率：`rect` 先与裁剪区 `clip`（整数）求交，再按 24.8 定点
/// 逐行写入（`antifilldot8`，`fillInner = true`）。`coverage` 覆盖 `clip`。
fn anti_fill_rect(rect: Rect, clip: IRect, coverage: &mut [u8]) {
    let cw = clip.width() as usize;
    let c = clip.to_rect();
    let r = Rect {
        l: rect.l.max(c.l),
        t: rect.t.max(c.t),
        r: rect.r.min(c.r),
        b: rect.b.min(c.b),
    };
    if !(r.l < r.r && r.t < r.b) {
        return;
    }
    let (l, t, rr, b) = (fdot8(r.l), fdot8(r.t), fdot8(r.r), fdot8(r.b));
    let mut put = |x: i32, y: i32, alpha: i32| {
        if alpha <= 0 {
            return;
        }
        let (u, v) = (x - clip.left, y - clip.top);
        if u < 0 || v < 0 || u >= clip.width() || v >= clip.height() {
            return;
        }
        coverage[v as usize * cw + u as usize] = alpha.min(255) as u8;
    };
    // SkAlphaMul(value, alpha256)。
    let alpha_mul = |a: i32, scale: i32| (a * scale) >> 8;
    // do_scanline。
    let scanline = |put: &mut dyn FnMut(i32, i32, i32), y: i32, alpha: i32| {
        if (l >> 8) == ((rr - 1) >> 8) {
            put(l >> 8, y, alpha_mul(alpha, rr - l));
            return;
        }
        let mut left = l >> 8;
        if l & 0xFF != 0 {
            put(left, y, alpha_mul(alpha, 256 - (l & 0xFF)));
            left += 1;
        }
        let rite = rr >> 8;
        for x in left..rite {
            put(x, y, alpha);
        }
        if rr & 0xFF != 0 {
            put(rite, y, alpha_mul(alpha, rr & 0xFF));
        }
    };
    if l >= rr || t >= b {
        return;
    }
    let mut top = t >> 8;
    if top == ((b - 1) >> 8) {
        scanline(&mut put, top, b - t - 1);
        return;
    }
    if t & 0xFF != 0 {
        scanline(&mut put, top, 256 - (t & 0xFF));
        top += 1;
    }
    let bot = b >> 8;
    if bot > top {
        let mut left = l >> 8;
        if left == ((rr - 1) >> 8) {
            for y in top..bot {
                put(left, y, rr - l - 1);
            }
        } else {
            if l & 0xFF != 0 {
                for y in top..bot {
                    put(left, y, 256 - (l & 0xFF));
                }
                left += 1;
            }
            let rite = rr >> 8;
            for y in top..bot {
                for x in left..rite {
                    put(x, y, 255);
                }
            }
            if rr & 0xFF != 0 {
                for y in top..bot {
                    put(rite, y, rr & 0xFF);
                }
            }
        }
    }
    if b & 0xFF != 0 {
        scanline(&mut put, bot, b & 0xFF);
    }
}

/// 一轴不需要缩放时为 1，否则为 `135 / σ`。
fn axis_scale(sigma: f32) -> f32 {
    if sigma > MAX_SIGMA {
        MAX_SIGMA / sigma
    } else {
        1.0
    }
}

/// 是否有一轴需要走缩放路径。
pub fn needs_rescale(sigma: [f32; 2]) -> bool {
    sigma.iter().any(|&s| image::map_sigma(s) > MAX_SIGMA)
}

/// `Builder::blur` 的输出半径 `ceil(3σ − 1e-3)`：σ > 135 时输出区比输入图层每侧多出这么多，之外为 0。
pub fn radius(sigma: f32) -> usize {
    let sigma = image::map_sigma(sigma);
    if sigma == 0.0 {
        return 0;
    }
    ceil_size(3.0 * sigma).max(0) as usize
}

/// σ 任一轴超过 135 时的完整路径：缩小 → 低分辨率模糊 → 按 `post` 平移后放大画到 `output`。
///
/// - `sigma`：图层空间的 `[横向, 纵向]` 标准差，先按 `SkBlurImageFilter::mapSigma`（[`image::map_sigma`]）
///   截到 532，非有限值置 0。
/// - `post`：模糊之后在图层空间追加的平移（投影的 `SkImageFilters::Offset`，没有就传 0）。
/// - `output`：要画到的设备区域（图层空间，等同 Skia 的目标图层与裁剪）。
///
/// 输入为空、与输出无关或矩阵不可逆时返回 `None`（结果全透明）。
pub fn blur(layer: &Layer<'_>, sigma: [f32; 2], post: [f32; 2], output: IRect) -> Option<Rescaled> {
    let channels = layer.channels;
    let src = layer.bounds;
    if channels == 0
        || src.is_empty()
        || layer.pixels.len() != src.width() as usize * src.height() as usize * channels
    {
        return None;
    }
    let sigma = sigma.map(image::map_sigma);
    let radii = sigma.map(|s| radius(s) as i32);
    // Offset 的 onGetInputLayerBounds：把所需输出反向平移后向外取整。
    let desired = Matrix::translate(post[0], post[1]).inverse_map_irect(output)?;
    let output_bounds = src.outset(radii[0], radii[1]).intersect(&desired)?;
    let sample_bounds = output_bounds.outset(radii[0], radii[1]);
    let scale = sigma.map(axis_scale);

    // ---- FilterResult::rescale（decal）----
    let visible = src.intersect(&sample_bounds)?;
    let source = {
        let mut pixels = vec![0u8; visible.width() as usize * visible.height() as usize * channels];
        let sw = src.width() as usize;
        let vw = visible.width() as usize;
        for row in 0..visible.height() as usize {
            let sy = (visible.top - src.top) as usize + row;
            let sx = (visible.left - src.left) as usize;
            pixels[row * vw * channels..(row + 1) * vw * channels]
                .copy_from_slice(&layer.pixels[(sy * sw + sx) * channels..][..vw * channels]);
        }
        Image {
            width: vw,
            height: visible.height() as usize,
            channels,
            pixels,
            origin: [visible.left, visible.top],
            padded: false,
        }
    };
    let mut steps = [step_count(scale[0]), step_count(scale[1])];
    let (low, low_transform) = if steps == [0, 0] {
        // 没有缩放也没有要解析的效果：直接取可见子集。
        let t = source.transform();
        (source, t)
    } else {
        let src_f = visible.to_rect();
        let final_scale = [
            if steps[0] > 0 { scale[0] } else { 1.0 },
            if steps[1] > 0 { scale[1] } else { 1.0 },
        ];
        let mut step_f = src_f;
        let mut image = source;
        // 每一步的倍数：前面的步缩 1/2，最后一步缩到恰好 `s`（按源尺寸与当前浮点尺寸之比）。
        let next = |steps: &mut i32, src_len: f32, step_len: f32, last: f32| -> f32 {
            if *steps == 0 {
                return 1.0;
            }
            let v = if *steps > 1 {
                0.5
            } else {
                src_len * last / step_len
            };
            *steps -= 1;
            v
        };
        loop {
            let fx = next(
                &mut steps[0],
                visible.width() as f32,
                step_f.width(),
                final_scale[0],
            );
            let fy = next(
                &mut steps[1],
                visible.height() as f32,
                step_f.height(),
                final_scale[1],
            );
            let dst_f = scale_about_center(step_f, fx, fy);
            let dst = dst_f.round_out();
            if dst.is_empty() {
                return None;
            }
            let xform = Matrix::rect_to_rect(step_f, dst_f);
            image = draw_step(&image, xform, dst)?;
            step_f = dst_f;
            if steps == [0, 0] {
                break;
            }
        }
        let t = Matrix::concat(Matrix::rect_to_rect(step_f, src_f), image.transform());
        (image, t)
    };

    // ---- 低分辨率模糊（Builder::blur 后半）----
    let inv_scale = [1.0 / low_transform.sx, 1.0 / low_transform.sy];
    let low_sigma = [
        (sigma[0] * inv_scale[0]).min(MAX_SIGMA),
        (sigma[1] * inv_scale[1]).min(MAX_SIGMA),
    ];
    let wanted = low_transform.inverse_map_irect(output_bounds)?;
    let max_low = IRect::new(0, 0, low.width as i32, low.height as i32)
        .outset(ceil_size(3.0 * low_sigma[0]), ceil_size(3.0 * low_sigma[1]));
    let relative = max_low.intersect(&wanted)?.outset(1, 1);
    // 工作区：包含源与输出，四周再留出模糊核的影响范围，区域外为 0（decal）。
    let border = [
        image::border(low_sigma[0]) as i32,
        image::border(low_sigma[1]) as i32,
    ];
    let work = IRect::new(
        relative.left.min(0) - border[0],
        relative.top.min(0) - border[1],
        relative.right.max(low.width as i32) + border[0],
        relative.bottom.max(low.height as i32) + border[1],
    );
    let (ww, wh) = (work.width() as usize, work.height() as usize);
    let mut buf = vec![0u8; ww * wh * channels];
    for row in 0..low.height {
        let y = (row as i32 - work.top) as usize;
        let x = (-work.left) as usize;
        buf[(y * ww + x) * channels..][..low.width * channels]
            .copy_from_slice(&low.pixels[row * low.width * channels..][..low.width * channels]);
    }
    image::blur_direct(&mut buf, ww, wh, channels, low_sigma);
    // 结果去掉多出的 1 像素（insetByPixel），带上放大变换。
    let content = IRect::new(
        relative.left + 1,
        relative.top + 1,
        relative.right - 1,
        relative.bottom - 1,
    );
    if content.is_empty() {
        return None;
    }
    let (bw, bh) = (content.width() as usize, content.height() as usize);
    let mut blurred = vec![0u8; bw * bh * channels];
    for row in 0..bh {
        let y = (content.top + row as i32 - work.top) as usize;
        let x = (content.left - work.left) as usize;
        blurred[row * bw * channels..][..bw * channels]
            .copy_from_slice(&buf[(y * ww + x) * channels..][..bw * channels]);
    }
    let result = Image {
        width: bw,
        height: bh,
        channels,
        pixels: blurred,
        origin: [0, 0],
        padded: false,
    };
    let result_transform = Matrix::concat(
        low_transform,
        Matrix::translate(content.left as f32, content.top as f32),
    );
    // decal 时按结果本身重算输出边界（结果的图层裁剪）。
    let layer_bounds = result_transform
        .map_irect(IRect::new(0, 0, bw as i32, bh as i32))
        .intersect(&desired)?;

    // ---- Offset（推迟的平移）与绘制 ----
    let offset = Matrix::translate(post[0], post[1]);
    let final_transform = Matrix::concat(offset, result_transform);
    let clip_layer = offset.map_irect(layer_bounds);
    let device = Matrix::concat(
        Matrix::translate(-(output.left as f32), -(output.top as f32)),
        final_transform,
    );
    let (ow, oh) = (output.width() as usize, output.height() as usize);
    let mut samples = vec![0u8; ow * oh * channels];
    let mut coverage = vec![0u8; ow * oh];
    let Some(clip) = clip_layer.intersect(&output) else {
        return Some(Rescaled {
            bounds: output,
            channels,
            samples,
            coverage,
        });
    };
    let clip_dev = IRect::new(
        clip.left - output.left,
        clip.top - output.top,
        clip.right - output.left,
        clip.bottom - output.top,
    );
    let inverse = device.invert()?;
    if device.is_integer_translate() {
        // SkTreatAsSprite：整数平移直接拷贝，不做抗锯齿。
        let (dx, dy) = (device.tx as i32, device.ty as i32);
        for y in clip_dev.top..clip_dev.bottom {
            for x in clip_dev.left..clip_dev.right {
                let (u, v) = (i64::from(x - dx), i64::from(y - dy));
                if u < 0 || v < 0 || u >= bw as i64 || v >= bh as i64 {
                    continue;
                }
                let i = y as usize * ow + x as usize;
                coverage[i] = 255;
                for c in 0..channels {
                    samples[i * channels + c] = result.texel(u, v, c);
                }
            }
        }
    } else {
        let rect = device.map_rect(Rect {
            l: 0.0,
            t: 0.0,
            r: bw as f32,
            b: bh as f32,
        });
        let mut cov = vec![0u8; clip_dev.width() as usize * clip_dev.height() as usize];
        anti_fill_rect(rect, clip_dev, &mut cov);
        let sampler = if upscale_needs_highp(inverse, clip_dev) {
            Sampler::HighpClamp { outset: false }
        } else {
            Sampler::LowpClamp { outset: false }
        };
        let src = Source::new(&result, false);
        let cw = clip_dev.width() as usize;
        for (k, &a) in cov.iter().enumerate() {
            if a == 0 {
                continue;
            }
            let x = clip_dev.left + (k % cw) as i32;
            let y = clip_dev.top + (k / cw) as i32;
            let i = y as usize * ow + x as usize;
            coverage[i] = a;
            sample(
                &src,
                sampler,
                inverse,
                x as f32 + 0.5,
                y as f32 + 0.5,
                &mut samples[i * channels..][..channels],
            );
        }
    }
    Some(Rescaled {
        bounds: output,
        channels,
        samples,
        coverage,
    })
}

/// 放大绘制是否因坐标超出 int16 改用 highp（`shouldUseHighPBilerp`）。
fn upscale_needs_highp(inverse: Matrix, clip: IRect) -> bool {
    let back = inverse.map_rect(clip.to_rect());
    let (hi, lo) = (f32::from(i16::MAX), f32::from(i16::MIN));
    [back.l, back.t, back.r, back.b]
        .iter()
        .any(|v| !v.is_finite() || *v > hi || *v < lo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_count_follows_skia() {
        // σ = 200：s = 0.675，一步。
        assert_eq!(step_count(135.0 / 200.0), 1);
        // σ = 135.1：s ≈ 0.99926 ≥ 1 − 1e-3，近似恒等，不缩放。
        assert_eq!(step_count(135.0 / 135.1), 0);
        // σ = 300：s = 0.45，ceil(1/s) = 3 → 2 步，最后一步 0.9 附近按 f32 比较。
        let s = 135.0f32 / 300.0;
        let expected = if s * 2.0 >= MULTI_PASS_LIMIT { 1 } else { 2 };
        assert_eq!(step_count(s), expected);
        // σ = 532（上限）：s ≈ 0.2538，ceil(1/s) = 4 → 2 步，最后一步 ≈ 0.51 < 0.9。
        assert_eq!(step_count(135.0 / 532.0), 2);
        assert_eq!(next_log2(1), 0);
        assert_eq!(next_log2(2), 1);
        assert_eq!(next_log2(3), 2);
        assert_eq!(next_log2(4), 2);
    }

    #[test]
    fn round_out_has_epsilon_tolerance() {
        let r = Rect {
            l: 2.0005,
            t: -1.0005,
            r: 7.0004,
            b: 3.2,
        };
        assert_eq!(r.round_out(), IRect::new(2, -1, 7, 4));
    }

    #[test]
    fn lowp_bilerp_is_exact_at_texel_centres_and_halfway() {
        let image = Image {
            width: 2,
            height: 1,
            channels: 1,
            pixels: vec![10, 200],
            origin: [0, 0],
            padded: false,
        };
        let src = Source::new(&image, false);
        let mut out = [0u8];
        lowp_bilerp(&src, 0.5, 0.5, &mut out);
        assert_eq!(out[0], 10);
        lowp_bilerp(&src, 1.5, 0.5, &mut out);
        assert_eq!(out[0], 200);
        lowp_bilerp(&src, 1.0, 0.5, &mut out);
        assert_eq!(out[0], 105);
    }

    #[test]
    fn fdot8_does_not_overflow_past_fixed_range() {
        // 32767 以内与 SkFixedToFDot8 逐位相同。
        assert_eq!(fdot8(0.25), 64);
        assert_eq!(fdot8(32767.5), 32767 * 256 + 128);
        // SkFloatToFixed 饱和到 SK_MaxS32FitsInFloat（2147483520）后 + 0x80 越过 i32::MAX。
        assert_eq!(fdot8(40_000.0), 8_388_608);
        assert_eq!(fdot8(f32::MAX), 8_388_608);
        assert_eq!(fdot8(-40_000.0), -8_388_607);
        // 宽于 32767 的裁剪区（Skia 在 drawRect 里改走路径光栅，本移植未覆盖）不再溢出。
        let clip = IRect::new(0, 0, 40_000, 1);
        let mut cov = vec![0u8; 40_000];
        anti_fill_rect(
            Rect {
                l: 0.5,
                t: 0.0,
                r: 39_999.5,
                b: 1.0,
            },
            clip,
            &mut cov,
        );
        assert_eq!(cov[0], 127);
        assert!(cov[1..32_767].iter().all(|&a| a == 255));
    }

    #[test]
    fn coverage_scales_like_lowp() {
        assert_eq!(apply_coverage(255, 128), 128);
        assert_eq!(apply_coverage(200, 255), 200);
        assert_eq!(apply_coverage(200, 0), 0);
        assert_eq!(apply_coverage(1, 1), 1);
    }

    #[test]
    fn anti_fill_rect_matches_fdot8_rules() {
        let clip = IRect::new(0, 0, 4, 1);
        let mut cov = vec![0u8; 4];
        // 一行内：alpha = B − T − 1 = 255，左边缘 FDot8 = 64 → SkAlphaMul(255, 192) = 191，右边缘 0.5 → SkAlphaMul(255, 128) = 127。
        anti_fill_rect(
            Rect {
                l: 0.25,
                t: 0.0,
                r: 2.5,
                b: 1.0,
            },
            clip,
            &mut cov,
        );
        assert_eq!(cov, vec![191, 255, 127, 0]);
    }

    #[test]
    fn huge_sigma_spreads_mass_far_beyond_the_layer() {
        let (w, h) = (200usize, 200usize);
        let pixels = vec![255u8; w * h];
        let layer = Layer {
            pixels: &pixels,
            bounds: IRect::new(0, 0, 200, 200),
            channels: 1,
        };
        let sigma = 150.0;
        assert_eq!(radius(sigma), 450);
        // 中心：40000 个不透明像素摊到 σ = 150 的高斯上，峰值约 0.28 → 72 附近。
        let centre = IRect::new(90, 90, 110, 110);
        let res = blur(&layer, [sigma; 2], [0.0; 2], centre).unwrap();
        assert!(res.coverage.iter().all(|&c| c == 255));
        let px = res.finish();
        let mid = px[10 * 20 + 10];
        assert!((50..=100).contains(&mid), "{mid}");
        // 离右边缘 205 像素：横向约 8%、纵向约 50%，在 10 附近。
        let far = IRect::new(400, 95, 410, 105);
        let res = blur(&layer, [sigma; 2], [0.0; 2], far).unwrap();
        let px = res.finish();
        let v = px[5 * 10 + 5];
        assert!((3..=20).contains(&v) && v < mid, "{v}");
        // 输出区越过 ceil(3σ) 的部分被图层裁掉。
        let outside = IRect::new(651, 95, 660, 105);
        let res = blur(&layer, [sigma; 2], [0.0; 2], outside);
        assert!(res.is_none_or(|r| r.coverage.iter().all(|&c| c == 0)));
    }
}
