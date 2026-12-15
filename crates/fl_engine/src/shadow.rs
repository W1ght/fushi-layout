//! CSS Backgrounds 3 盒阴影。外阴影挖去边框盒，内阴影只在内边距盒中可见。
//! 仅在请求绘制帧时栅格化，借用既有图片资源表，不在 L1 路径生成蒙版或编码图片。
use super::{
    eval_length_px, split_top_level, split_top_level_ws, CascadedColor, ComputedStyle,
    LengthContext,
};
use crate::{
    fragments::Rect,
    frame::{Clip, Command, Radii, RasterMode, Scene},
    images::MAX_PIXELS,
};
use tiny_skia::Pixmap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shadow {
    inset: bool,
    lengths: [f64; 4],
    color: CascadedColor,
}

fn parse_one(input: &str, ctx: LengthContext) -> Option<Shadow> {
    let mut inset = false;
    let mut color = None;
    let mut lengths = [0.; 4];
    let mut count = 0;
    let mut closed = false;
    for token in split_top_level_ws(input) {
        if token.eq_ignore_ascii_case("inset") {
            if inset {
                return None;
            }
            inset = true;
        } else if let Some(c) = CascadedColor::parse(token) {
            if color.replace(c).is_some() {
                return None;
            }
        } else {
            if closed || count >= 4 {
                return None;
            }
            let px = eval_length_px(token, ctx)?;
            if !px.is_finite() || (count == 2 && px < 0. && !token.contains('(')) {
                return None;
            }
            lengths[count] = if count == 2 { px.max(0.) } else { px };
            count += 1;
            continue;
        }
        // 颜色与 inset 可以在长度序列之前或之后，但不能把长度序列拆开。
        closed = count > 0;
    }
    (count >= 2).then_some(Shadow {
        inset,
        lengths,
        color: color.unwrap_or(CascadedColor::Current),
    })
}

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if key != "box-shadow" {
        return false;
    }
    match val.to_ascii_lowercase().as_str() {
        "none" | "initial" | "unset" => style.shadows.clear(),
        "inherit" => style.shadows.clone_from(&parent.shadows),
        _ => {
            let entries = split_top_level(val, b',');
            if entries.len() <= 64 {
                if let Some(list) = entries
                    .into_iter()
                    .map(|v| parse_one(v, ctx))
                    .collect::<Option<Vec<_>>>()
                {
                    style.shadows = list;
                }
            }
        }
    }
    true
}

/// 画布坐标中的边界。先和视口相交，避免离屏的大偏移导致分配巨幅图片。
#[derive(Clone, Copy)]
struct Shape {
    bounds: [f64; 4],
    radii: Radii,
}
impl Shape {
    fn source(self, offset: [f64; 2], spread: f64) -> Self {
        let [l, t, r, b] = self.bounds;
        let [x, y] = offset;
        let radii = self.radii.map(|pair| {
            pair.map(|v| {
                // CSS Backgrounds §4.2：当圆角比扩张量小时，按三次曲线过渡至直角。
                let delta = if v < spread {
                    // 立方写成乘法，不经 `powi`（其精度标准库不作保证）。
                    let t = 1. - v / spread;
                    spread * (1. - t * t * t)
                } else {
                    spread
                };
                (v + delta).max(0.)
            })
        });
        Self {
            bounds: [
                l + x - spread,
                t + y - spread,
                r + x + spread,
                b + y + spread,
            ],
            radii,
        }
    }

    /// 求给定扫描线与圆角矩形的交区间。
    fn span(self, y: f64) -> (f64, f64) {
        let [l, t, r, b] = self.bounds;
        let inset = |[rx, ry]: [f64; 2], d: f64| {
            if d >= ry || ry == 0. {
                0.
            } else {
                let k = 1. - d / ry;
                rx * (1. - (1. - k * k).max(0.).sqrt())
            }
        };
        let [tl, tr, br, bl] = self.radii;
        (
            l + inset(tl, y - t).max(inset(bl, b - y)),
            r - inset(tr, y - t).max(inset(br, b - y)),
        )
    }

    fn mask(self, [x, y]: [f64; 2], w: usize, h: usize) -> Vec<u8> {
        let [l, t, r, b] = self.bounds;
        let mut mask = vec![0; w * h];
        if l >= r || t >= b {
            return mask;
        }
        let mut row = vec![0f32; w];
        for (i, dst) in mask.chunks_exact_mut(w).enumerate() {
            let yy = y + i as f64;
            if yy >= b || yy + 1. <= t {
                continue;
            }
            // 亚像素行横向按面积积分，不把 CSS 半像素边缘截断。
            row.fill(0.);
            let top = t.max(yy);
            let step = (b.min(yy + 1.) - top) / 4.;
            for n in 0..4 {
                let (start, end) = self.span(top + (f64::from(n) + 0.5) * step);
                let left = (start - x).max(0.);
                let right = (end - x).min(w as f64);
                if left >= right {
                    continue;
                }
                for (j, amount) in row
                    .iter_mut()
                    .enumerate()
                    .take(right.ceil() as usize)
                    .skip(left as usize)
                {
                    let area = (right.min(j as f64 + 1.) - left.max(j as f64)) * step;
                    *amount += (area * 255.) as f32;
                }
            }
            for (target, alpha) in dst.iter_mut().zip(&row) {
                *target = alpha.round() as u8;
            }
        }
        mask
    }
}

/// 从外阴影中移除肯定完全透明的大块中心。四个带互不重叠，在滤波前各自补足采样区。
#[derive(Clone, Copy)]
enum Band {
    Top,
    Bottom,
    Left,
    Right,
    Whole,
}

struct Tile {
    hole: Shape,
    cast: Shape,
    bounds: [f64; 4],
    /// 采样区在输出四周多取的像素：不小于模糊核的单侧影响范围，区域外按透明处理不影响输出。
    halo: usize,
    /// 设备像素中的标准差（Blink `BlurRadiusToStdDev`：模糊半径的一半）。
    sigma: f64,
    inset: bool,
    color: [u8; 4],
}

#[cfg(all(windows, feature = "windows-skia"))]
use crate::frame::tiles;

#[cfg(all(windows, feature = "windows-skia"))]
use crate::fragments::Rect as Bounds;
#[cfg(all(windows, feature = "windows-skia"))]
use crate::frame::skia_contour;

impl Tile {
    /// Windows 对照构建让 Skia 在透明图层上直接生成蒙版，保留小半径的
    /// 高斯核、圆角的亚像素覆盖与同一套预乘取整。输出仍是跨端的标准 PNG。
    #[cfg(all(windows, feature = "windows-skia"))]
    fn native_shadow(&self, image: &mut Pixmap) -> Result<(), String> {
        use skia_safe::{surfaces, AlphaType, ColorType, ImageInfo};

        let bounds = self.bounds.map(|v| v as i32);
        let [x0, y0, _, _] = bounds;
        let stride = image.width() as usize * 4;
        let tiled = !self.inset && self.hole.radii != [[0.; 2]; 4];
        // 在整条阴影带上直接裁圆角会改变远端曲线的浮点投影及抗锯齿覆盖。
        let dims = if tiled {
            (tiles::SIDE, tiles::SIDE)
        } else {
            (image.width() as i32, image.height() as i32)
        };
        let info = ImageInfo::new_n32(dims, AlphaType::Premul, None);
        let mut surface = surfaces::raster(&info, None, None).ok_or("无法分配阴影图层")?;
        let mut draw = |origin: [i32; 2], [l, t, r, b]: [i32; 4]| -> Result<(), String> {
            let canvas = surface.canvas();
            let save = canvas.save();
            self.draw_native_shadow(canvas, origin.map(f64::from));
            canvas.restore_to_count(save);
            let rgba = ImageInfo::new((r - l, b - t), ColorType::RGBA8888, AlphaType::Premul, None);
            let off = (t - y0) as usize * stride + (l - x0) as usize * 4;
            if !canvas.read_pixels(
                &rgba,
                &mut image.data_mut()[off..],
                stride,
                (l - origin[0], t - origin[1]),
            ) {
                return Err("无法读回阴影蒙版".into());
            }
            Ok(())
        };
        if !tiled {
            return draw([x0, y0], bounds);
        }
        for (origin, region) in tiles::regions(bounds) {
            draw(origin, region)?;
        }
        Ok(())
    }

    #[cfg(all(windows, feature = "windows-skia"))]
    fn draw_native_shadow(&self, canvas: &skia_safe::Canvas, [x, y]: [f64; 2]) {
        use skia_safe::{BlurStyle, ClipOp, Color, MaskFilter, Paint, Point, RRect, Rect};
        let rounded = |s: Shape| {
            let [l, t, r, b] = s.bounds;
            let bounds = Rect::new(
                (l - x) as f32,
                (t - y) as f32,
                (r - x) as f32,
                (b - y) as f32,
            );
            let mut shape = RRect::default();
            shape.set_rect_radii(
                bounds,
                &s.radii.map(|[a, b]| Point::new(a as f32, b as f32)),
            );
            shape
        };
        canvas.clear(Color::TRANSPARENT);
        let mut paint = Paint::default();
        let [r, g, b, a] = self.color;
        paint
            .set_color(Color::from_argb(a, r, g, b))
            .set_anti_alias(true);
        if self.sigma > 0. {
            paint.set_mask_filter(MaskFilter::blur(
                BlurStyle::Normal,
                self.sigma as f32,
                false,
            ));
        }
        if self.inset {
            canvas.clip_rrect(rounded(self.hole), ClipOp::Intersect, true);
            // 用比卷积窗口更宽的外框构成反向蒙版。外沿不能参与内轮廓的模糊。
            let [l, t, r, b] = self.cast.bounds;
            let margin = 3. * self.sigma + 2.;
            let [left, top, right, bottom] = self.hole.bounds;
            let outer = Rect::new(
                (l.min(left) - x - margin) as f32,
                (t.min(top) - y - margin) as f32,
                (r.max(right) - x + margin) as f32,
                (b.max(bottom) - y + margin) as f32,
            );
            if l < r && t < b {
                canvas.draw_drrect(RRect::new_rect(outer), rounded(self.cast), &paint);
            } else {
                canvas.draw_rect(outer, &paint);
            }
        } else {
            let [left, top, right, bottom] = self.hole.bounds;
            let rect = Bounds {
                x: left - x,
                y: top - y,
                width: right - left,
                height: bottom - top,
            };
            // 以分块局部坐标细分圆锥曲线，与边框阴影的轮廓裁剪同一数值路径。
            let contour = (self.hole.radii != [[0.; 2]; 4])
                .then(|| skia_contour::contour(canvas, rect, self.hole.radii, true))
                .flatten();
            if let Some(path) = contour {
                canvas.clip_path(&path, ClipOp::Difference, true);
            } else {
                canvas.clip_rrect(rounded(self.hole), ClipOp::Difference, true);
            }
            canvas.draw_rrect(rounded(self.cast), &paint);
        }
    }

    fn render(&self, dpr: f64, mode: RasterMode) -> Result<Option<(Rect, Pixmap)>, String> {
        let [x, y, r, b] = self.bounds;
        if x >= r || y >= b {
            return Ok(None);
        }
        let (width, height) = ((r - x) as u32, (b - y) as u32);
        let halo = self.halo;
        let w = width as usize + 2 * halo;
        let h = height as usize + 2 * halo;
        if w.checked_mul(h)
            .is_none_or(|area| area > MAX_PIXELS as usize)
        {
            return Err("阴影采样区超出图片像素上限".into());
        }
        let rect = Rect {
            x: x / dpr,
            y: y / dpr,
            width: (r - x) / dpr,
            height: (b - y) / dpr,
        };
        let mut image = Pixmap::new(width, height).ok_or("无法分配阴影图片")?;
        match mode {
            RasterMode::Portable => {}
            #[cfg(all(windows, feature = "windows-skia"))]
            RasterMode::Windows => {
                // 对表面分配和底层蒙版同时设限，失败时不静默切换绘制端。
                let [l, t, r, b] = self.cast.bounds;
                let [x0, y0, x1, y1] = self.hole.bounds;
                let pad = 6. * self.sigma + 4.;
                let area = (x1.max(r) - x0.min(l) + pad) * (y1.max(b) - y0.min(t) + pad);
                if area > MAX_PIXELS as f64
                    || self
                        .cast
                        .bounds
                        .iter()
                        .chain(&self.hole.bounds)
                        .any(|v| !v.is_finite() || v.abs() >= 1_000_000.)
                {
                    return Err("Skia 阴影轮廓超出采样预算".into());
                }
                self.native_shadow(&mut image)?;
                let visible = image.pixels().iter().any(|p| p.alpha() != 0);
                return Ok(visible.then_some((rect, image)));
            }
        }
        // Blink 用 DrawLooper 给填充设置 SkMaskFilter::MakeBlur，CPU 光栅走 SkBlurMaskFilterImpl：
        // 外阴影是单个矩形（FillRect）且满足九宫格条件时走 filterRectsToNine：对缩小后的矩形生成
        // SkBlurMask::BlurRect 解析蒙版，再由 draw_nine 拉伸（四角原样、四边重复中心行列、中间填满）；
        // 其余（圆角、内阴影的「外框减投射形状」、相对模糊太小的矩形）把抗锯齿形状画进 A8
        // 蒙版再交给 SkMaskBlurFilter。两者都在 fl_blur::mask，与图像模糊（文字投影、blur()）
        // 的阈值和取整都不同。
        let sigma = self.sigma as f32;
        let [cl, ct, cr, cb] = self.cast.bounds.map(|v| v as f32);
        let cast = [cl, ct, cr, cb];
        let analytic = if !self.inset && self.cast.radii == [[0.; 2]; 4] {
            fl_blur::mask::NinePatch::new(sigma, cast)
        } else {
            None
        };
        let mut mask = Vec::new();
        let mut blurred = None;
        if analytic.is_none() {
            mask = self.cast.mask([x - halo as f64, y - halo as f64], w, h);
            if self.inset {
                // 内阴影画的是外框减去投射形状（FillRectWithContouredHole），模糊的是取反后的覆盖率。
                for v in &mut mask {
                    *v = 255 - *v;
                }
            }
            // σ 太小（hasNoBlur）时 Skia 改画未模糊的形状。
            blurred = fl_blur::mask::blur(&mask, w, h, sigma);
        }
        let clip = self.hole.mask([x, y], width as usize, height as usize);
        // 先将阴影色预乘，再用相同的覆盖率缩放四个通道。先量化 alpha 后
        // 重新乘颜色会使深色背景上的极淡阴影反而出现亮边。
        let mut premul = self.color;
        for c in &mut premul[..3] {
            *c = ((u32::from(*c) * u32::from(self.color[3]) + 127) / 255) as u8;
        }
        let mut visible = false;
        for (i, p) in image.data_mut().chunks_exact_mut(4).enumerate() {
            let row = i / width as usize;
            let col = i % width as usize;
            let a = u32::from(if let Some(rect) = &analytic {
                rect.at(x as i64 + col as i64, y as i64 + row as i64)
            } else if let Some(b) = &blurred {
                let [bx, by] = b.border;
                b.pixels[(row + halo + by) * b.width + halo + bx + col]
            } else {
                mask[(row + halo) * w + halo + col]
            });
            let c = u32::from(clip[i]);
            let coverage = if self.inset { a * c } else { a * (255 - c) };
            let weight = (coverage + 127) / 255 + 1;
            for (dst, channel) in p.iter_mut().zip(premul) {
                *dst = ((weight * u32::from(channel)) >> 8) as u8;
            }
            visible |= p[3] != 0;
        }
        Ok(visible.then_some((rect, image)))
    }
}

impl Shadow {
    fn tile(
        self,
        hole: Shape,
        band: Band,
        color: [u8; 4],
        dpr: f64,
        viewport: [f64; 2],
        mode: RasterMode,
    ) -> Result<Option<(Rect, Pixmap)>, String> {
        let [ox, oy, blur, spread] = self.lengths.map(|v| v * dpr);
        // Blink ShadowData::BlurAsSigma：σ = 模糊半径 · 0.5（f32，CSS 像素，与投影图层共用
        // drop_shadow::blur_radius_to_std_dev）；DrawLooper 以 kShadowRespectsTransforms 建
        // SkMaskFilter，设备 σ 是 CTM 的 mapRadius，均匀缩放下即 f32 的 σ · dpr（sqrt(x·x) = |x|）。
        // 按同样的 f32 顺序算，避免 f64 先乘后截的末位差。
        let sigma =
            crate::frame::drop_shadow::blur_radius_to_std_dev(self.lengths[2] as f32) * dpr as f32;
        // 三次均值卷积的等效窗口约为 3·sqrt(2π)·σ / 4。
        let diameter = (blur * 0.5 * (3. * std::f64::consts::TAU.sqrt() / 4.)).round();
        if ![ox, oy, spread, diameter].iter().all(|v| v.is_finite()) || diameter > 1024. {
            return Err("阴影参数或模糊半径超出支持范围".into());
        }
        let hole = Shape {
            bounds: hole.bounds.map(|v| v * dpr),
            radii: hole.radii.map(|rr| rr.map(|v| v * dpr)),
        };
        let cast = hole.source([ox, oy], if self.inset { -spread } else { spread });
        let halo = match mode {
            // 蒙版模糊的单侧外扩（SkMaskBlurFilter 的 margin）与 BlurRect 的轮廓半宽 ceil(6σ)/2
            // 取大者，再多留一格给轮廓边界的四舍五入。
            RasterMode::Portable => {
                let border = fl_blur::mask::border(sigma) as f64;
                border.max(((3. * blur).ceil() / 2.).floor() + 1.)
            }
            #[cfg(all(windows, feature = "windows-skia"))]
            RasterMode::Windows => (3. * (diameter / 2.).floor()).max((1.5 * blur).ceil()),
        };
        let [l, t, r, b] = hole.bounds;
        let [sl, st, sr, sb] = cast.bounds;
        if !self.inset && (sl >= sr || st >= sb) {
            return Ok(None);
        }
        let [mut x, mut y, mut end_x, mut end_y] = if self.inset {
            hole.bounds
        } else {
            [sl - halo, st - halo, sr + halo, sb + halo]
        };
        let [tl, tr, br, bl] = hole.radii;
        let top = (t + tl[1].max(tr[1])).ceil();
        let bottom = (b - bl[1].max(br[1])).floor().max(top);
        match band {
            Band::Whole => {}
            Band::Top => end_y = end_y.min(top),
            Band::Bottom => y = y.max(bottom),
            Band::Left | Band::Right => {
                y = y.max(top);
                end_y = end_y.min(bottom);
                if matches!(band, Band::Left) {
                    end_x = end_x.min(l.ceil());
                } else {
                    x = x.max(r.floor().max(l.ceil()));
                }
            }
        }
        let [vw, vh] = viewport.map(|v| (v * dpr).round());
        let bounds = [
            x.floor().max(0.),
            y.floor().max(0.),
            end_x.ceil().min(vw),
            end_y.ceil().min(vh),
        ];
        Tile {
            hole,
            cast,
            bounds,
            halo: halo as usize,
            sigma: f64::from(sigma),
            inset: self.inset,
            color,
        }
        .render(dpr, mode)
    }
}

pub(crate) fn enqueue(scene: &mut Scene, style: &ComputedStyle, rect: Rect, inset: bool) {
    if style.shadows.is_empty() || rect.width <= 0. || rect.height <= 0. {
        return;
    }
    let [t, r, b, l] = if inset { style.border_width } else { [0.; 4] };
    let radii = if inset {
        style.resolved_padding_radii(rect.width, rect.height)
    } else {
        style.resolved_border_radii(rect.width, rect.height)
    };
    let bounds = [
        rect.x + l,
        rect.y + t,
        rect.x + rect.width - r,
        rect.y + rect.height - b,
    ]
    .map(|v| (v + 0.5).floor());
    let hole = Shape { bounds, radii };
    let bands: &[Band] = if inset {
        &[Band::Whole]
    } else {
        &[Band::Top, Band::Bottom, Band::Left, Band::Right]
    };
    for &shadow in style.shadows.iter().rev().filter(|s| s.inset == inset) {
        let color = shadow.color.resolve(style.color);
        if color[3] == 0 {
            continue;
        }
        for &band in bands {
            scene.raster_with_mode(move |dpr, viewport, mode| {
                shadow.tile(hole, band, color, dpr, viewport, mode)
            });
        }
    }
}

/// 断开的盒（`box-decoration-break: slice`）的一段：`include` 为 `[上, 右, 下, 左]` 各边是否属于本段
/// （断开处的边不属于）。对齐 Blink `PaintNormalBoxShadow` / `PaintInsetBoxShadow` 的
/// `sides_to_include`：
/// - 不属于本段的边两端没有圆角；
/// - 投影形状越过断开的边延伸（`AdjustRectForSideClipping`：外阴影延伸 max(偏移, 0) + 模糊半径），
///   使断口处看不到阴影的边缘与模糊衰减；
/// - 外阴影裁到「各属于本段的边向外留足阴影范围、断开的边贴着盒边」的矩形（`ClipToSides`），
///   内阴影裁到本段的内边距盒。
pub(crate) fn enqueue_sides(
    scene: &mut Scene,
    style: &ComputedStyle,
    rect: Rect,
    inset: bool,
    include: [bool; 4],
) {
    if include == [true; 4] {
        enqueue(scene, style, rect, inset);
        return;
    }
    if style.shadows.is_empty() || rect.width <= 0. || rect.height <= 0. {
        return;
    }
    let [t, r, b, l] = if inset { style.border_width } else { [0.; 4] };
    let mut radii = if inset {
        style.resolved_padding_radii(rect.width, rect.height)
    } else {
        style.resolved_border_radii(rect.width, rect.height)
    };
    // 圆角顺序 [左上, 右上, 右下, 左下]；一条边不属于本段时，它两端的圆角都去掉。
    for (side, corners) in [(0, [0, 1]), (1, [1, 2]), (2, [2, 3]), (3, [3, 0])] {
        if !include[side] {
            for c in corners {
                radii[c] = [0.; 2];
            }
        }
    }
    let bounds = [
        rect.x + l,
        rect.y + t,
        rect.x + rect.width - r,
        rect.y + rect.height - b,
    ]
    .map(|v| (v + 0.5).floor());
    let bands: &[Band] = if inset {
        &[Band::Whole]
    } else {
        &[Band::Top, Band::Bottom, Band::Left, Band::Right]
    };
    for &shadow in style.shadows.iter().rev().filter(|s| s.inset == inset) {
        let color = shadow.color.resolve(style.color);
        if color[3] == 0 {
            continue;
        }
        let [ox, oy, blur, spread] = shadow.lengths;
        let mut extended = bounds;
        if !include[3] {
            extended[0] -= libm::fmax(ox, 0.) + blur;
        }
        if !include[0] {
            extended[1] -= libm::fmax(oy, 0.) + blur;
        }
        if !include[1] {
            extended[2] += blur - libm::fmin(ox, 0.);
        }
        if !include[2] {
            extended[3] += blur - libm::fmin(oy, 0.);
        }
        let keep = if inset {
            let [x0, y0, x1, y1] = bounds;
            Rect {
                x: x0,
                y: y0,
                width: x1 - x0,
                height: y1 - y0,
            }
        } else {
            // 「伪无穷」的外扩量：足以容下偏移、扩张与模糊。
            let reach = 2. * blur + ox.abs() + oy.abs() + spread.abs() + 1.;
            let out = |side: usize| if include[side] { reach } else { 0. };
            Rect {
                x: rect.x - out(3),
                y: rect.y - out(0),
                width: rect.width + out(3) + out(1),
                height: rect.height + out(0) + out(2),
            }
        };
        scene.commands.push(Command::Push {
            opacity: 1.,
            clip: Some(Clip {
                rect: keep,
                radii: [[0.; 2]; 4],
                transform: None,
            }),
            fold: false,
            transformed: false,
        });
        let hole = Shape {
            bounds: extended,
            radii,
        };
        for &band in bands {
            scene.raster_with_mode(move |dpr, viewport, mode| {
                shadow.tile(hole, band, color, dpr, viewport, mode)
            });
        }
        scene.commands.push(Command::Pop);
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        dom::DomTree,
        frame::{Command, Frame},
        images::Image,
        pipeline::{render_parsed_frame, Axes},
        render_html,
        style::MatrixInjection,
        RenderOptions,
    };
    use std::path::Path;

    fn opts(dpr: f64) -> RenderOptions {
        RenderOptions {
            case_id: "shadow".into(),
            viewport_width: 100.,
            viewport_height: 90.,
            device_pixel_ratio: dpr,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../.."
            ))),
        }
    }

    fn render(css: &str, dpr: f64) -> Result<Frame, String> {
        let html=format!("<!doctype html><style>body{{margin:20px}} div{{width:40px;height:30px;{css}}}</style><div></div>");
        render_parsed_frame(
            DomTree::parse_document(&html),
            Path::new("."),
            &opts(dpr),
            &Axes::default(),
        )
        .map(|(_, _, f)| f)
    }

    fn pixel(frame: &Frame, x: f64, y: f64) -> Vec<[u8; 4]> {
        let mut colors = Vec::new();
        for op in &frame.commands {
            let Command::Image { resource, rect } = op else {
                continue;
            };
            let [px, py] = [x - rect.x, y - rect.y].map(|v| (v * frame.dpr).floor() as i32);
            if px < 0 || py < 0 {
                continue;
            }
            let [w, h] = [rect.width, rect.height].map(|v| (v * frame.dpr).round() as u32);
            if px as u32 >= w || py as u32 >= h {
                continue;
            }
            let image = Image::from_data_url(&frame.images[*resource]).unwrap();
            let bitmap = image.native_png(w, h).unwrap();
            if let Some(c) = bitmap
                .pixel(px as u32, py as u32)
                .filter(|c| c.alpha() != 0)
            {
                colors.push([c.red(), c.green(), c.blue(), c.alpha()]);
            }
        }
        colors
    }

    #[test]
    fn outsets_are_back_to_front_and_the_inside_stays_clear() {
        for dpr in [1., 1.5, 2., 3.] {
            let frame=render("color:blue;box-shadow:currentColor 5px 3px, 6px 2px red;box-shadow:4px 3px red,1px 1px -2px blue",dpr).unwrap();
            assert_eq!(
                pixel(&frame, 62., 30.),
                vec![[255, 0, 0, 255], [0, 0, 255, 255]]
            );
            assert!(pixel(&frame, 59., 30.).is_empty());
            assert!(pixel(&frame, 22., 51.).is_empty());
        }
    }

    #[test]
    fn inset_shadow_is_above_background_and_within_padding_box() {
        let f = render(
            "box-shadow:inset 4px 0 green,0 0 0 3px blue; border:2px solid red;background:#ff0",
            2.,
        )
        .unwrap();
        assert_eq!(pixel(&f, 19., 31.), vec![[0, 0, 255, 255]]);
        assert!(pixel(&f, 21., 31.).is_empty());
        assert_eq!(pixel(&f, 23., 31.), vec![[0, 128, 0, 255]]);
        assert!(pixel(&f, 28., 31.).is_empty());
        let bg = f
            .commands
            .iter()
            .position(|cmd| {
                matches!(
                    cmd,
                    Command::Box {
                        color: [255, 255, 0, 255],
                        ..
                    }
                )
            })
            .unwrap();
        let stroke = f
            .commands
            .iter()
            .position(|cmd| {
                matches!(
                    cmd,
                    Command::Box {
                        color: [255, 0, 0, 255],
                        ..
                    }
                )
            })
            .unwrap();
        assert!(matches!(f.commands[bg + 1], Command::Image { .. }));
        assert!(stroke > bg + 1);
        assert!(matches!(f.commands[bg - 1], Command::Image { .. }));
    }

    #[test]
    fn rounded_blur_bands_do_not_overlap_or_hide_the_corners() {
        let f = render(
            "border-radius:10px;box-shadow:0 0 6px 2px rgba(40,60,80,.5)",
            2.,
        )
        .unwrap();
        assert!(pixel(&f, 30., 25.).is_empty());
        assert!(!pixel(&f, 21., 21.).is_empty());
        let near = pixel(&f, 60., 35.)[0][3];
        let far = pixel(&f, 65., 35.)[0][3];
        assert!(
            near > far && far > 0 && near <= 128,
            "near={near}, far={far}"
        );
        let line: Vec<_> = (29..32).map(|y| pixel(&f, 60., f64::from(y))).collect();
        assert!(line.iter().all(|p| p.len() == 1));
        // 圆角交界处本来有亮度梯度，验证拼接与一次性卷积的整幅蒙版逐像素相等。
        let hole = super::Shape {
            bounds: [20., 20., 60., 50.],
            radii: [[10., 10.]; 4],
        };
        let color = [40, 60, 80, 128];
        let shadow = super::Shadow {
            inset: false,
            lengths: [0., 0., 6., 2.],
            color: super::CascadedColor::Absolute(color),
        };
        let (region, expected) = shadow
            .tile(
                hole,
                super::Band::Whole,
                color,
                f.dpr,
                f.viewport,
                super::RasterMode::Portable,
            )
            .unwrap()
            .unwrap();
        let mut stitched = vec![0; expected.pixels().len()];
        let mut seen = vec![false; stitched.len()];
        for cmd in &f.commands {
            let Command::Image { resource, rect } = cmd else {
                continue;
            };
            let [x, y, w, h] = [
                rect.x - region.x,
                rect.y - region.y,
                rect.width,
                rect.height,
            ]
            .map(|n| (n * f.dpr).round() as usize);
            let image = Image::from_data_url(&f.images[*resource]).unwrap();
            let tile = image.native_png(w as u32, h as u32).unwrap();
            for (j, c) in tile.pixels().iter().enumerate() {
                let i = (y + j / w) * expected.width() as usize + x + j % w;
                assert!(!seen[i], "分片重叠");
                seen[i] = true;
                stitched[i] = c.alpha();
            }
        }
        for (i, c) in expected.pixels().iter().enumerate() {
            assert_eq!(stitched[i], c.alpha(), "分片与整幅模糊结果不一致，像素 {i}");
        }
    }

    #[test]
    fn geometry_only_never_materializes_oversize_shadow() {
        let html =
            "<!doctype html><div style='width:30px;height:20px;box-shadow:0 0 10000px'></div>";
        assert!(render_html(html, Path::new("."), &opts(3.)).is_ok());
        assert!(render("box-shadow:0 0 10000px", 3.).is_err());
        assert!(render("box-shadow:200000px 0 red", 3.)
            .unwrap()
            .images
            .is_empty());
        assert!(render("box-shadow:0 0 transparent", 3.)
            .unwrap()
            .images
            .is_empty());
    }

    #[test]
    fn sliced_fragments_clip_the_shadow_at_the_break() {
        // slice：第 0 段（y 20..70）在下边断开，第 1 段（y 20..50）在上边断开。
        // 阴影裁剪矩形在断开的一侧贴着段的边，其余三侧向外留出阴影范围（Blink ClipToSides）。
        let html = "<!doctype html><style>body{margin:20px}
            section{columns:2;column-gap:20px;column-fill:auto;width:200px;height:50px}
            div{height:80px;box-shadow:0 0 0 4px red}</style><section><div></div></section>";
        let frame = render_parsed_frame(
            DomTree::parse_document(html),
            Path::new("."),
            &opts(1.),
            &Axes::default(),
        )
        .map(|(_, _, f)| f)
        .unwrap();
        let clips: Vec<_> = frame
            .commands
            .iter()
            .filter_map(|c| match c {
                Command::Push {
                    clip: Some(clip), ..
                } => Some(clip.rect),
                _ => None,
            })
            .collect();
        assert!(clips
            .iter()
            .any(|r| r.y < 20. && (r.y + r.height - 70.).abs() < 1e-9 && r.x < 20.));
        assert!(clips
            .iter()
            .any(|r| r.y == 20. && r.y + r.height > 50. && r.x < 130.));
    }
}
