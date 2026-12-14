//! CSS Shapes 1 §3：浮动的 `shape-outside` 几何，以及给行盒用的逐行排除区间。
//!
//! 对应 Blink `ShapeOutsideInfo` + `Shape::GetExcludedInterval`：
//! - circle / ellipse / inset / 盒关键字都化成圆角矩形（`BoxShape`，圆与椭圆是四角半径
//!   等于半轴的圆角矩形，与 `RectangleShape` 结果一致）；
//! - polygon 按边求投影（`PolygonShape`），shape-margin 用平移边加顶点圆近似外扩轮廓；
//! - 图片按 alpha 通道逐像素行取最左、最右的不透明像素（`RasterShape`），
//!   shape-margin 用整数圆在相邻行间外扩（`RasterShapeIntervals::ComputeShapeMarginIntervals`）。
//!
//! 所有坐标都以浮动的外边距盒左上角为原点。浮动放置与新格式化上下文避让只看外边距盒，
//! 形状只影响行盒（CSS Shapes 1 §3.1）。

use super::{LayoutContext, NodeId};
use crate::style::shape_style::{BasicShape, ShapeBox, ShapeOutside, ShapeRadius};
use crate::style::ComputedStyle;

/// 圆角矩形：位置、尺寸与左上、右上、右下、左下四角的（水平, 垂直）半径。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RoundedRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radii: [(f64, f64); 4],
}

impl RoundedRect {
    fn max_x(&self) -> f64 {
        self.x + self.w
    }
    fn max_y(&self) -> f64 {
        self.y + self.h
    }

    /// CSS Backgrounds 3 §5.5：相邻两角半径之和超过边长时等比缩小所有半径。
    fn constrain(mut self) -> Self {
        let [tl, tr, br, bl] = self.radii;
        let mut f: f64 = 1.;
        let mut fit = |sum: f64, side: f64| {
            if sum > side && sum > 0. {
                f = f.min(side / sum);
            }
        };
        fit(tl.0 + tr.0, self.w);
        fit(bl.0 + br.0, self.w);
        fit(tl.1 + bl.1, self.h);
        fit(tr.1 + br.1, self.h);
        if f < 1. {
            for r in &mut self.radii {
                *r = (r.0 * f, r.1 * f);
            }
        }
        self
    }

    fn is_rounded(&self) -> bool {
        self.radii.iter().any(|r| r.0 > 0. && r.1 > 0.)
    }

    /// Blink `FloatRoundedRect::Inflate` + `ExpandRadii`：shape-margin 外扩，各角半径同加。
    fn outset(&self, m: f64) -> Self {
        if m <= 0. {
            return self.clone();
        }
        let mut radii = self.radii;
        for r in &mut radii {
            *r = ((r.0 + m).max(0.), (r.1 + m).max(0.));
        }
        Self {
            x: self.x - m,
            y: self.y - m,
            w: self.w + 2. * m,
            h: self.h + 2. * m,
            radii,
        }
    }

    /// 四角的角矩形 (x, y, w, h)。
    fn corner(&self, i: usize) -> (f64, f64, f64, f64) {
        let (rw, rh) = self.radii[i];
        match i {
            0 => (self.x, self.y, rw, rh),
            1 => (self.max_x() - rw, self.y, rw, rh),
            2 => (self.max_x() - rw, self.max_y() - rh, rw, rh),
            _ => (self.x, self.max_y() - rh, rw, rh),
        }
    }

    /// Blink `FloatRoundedRect::XInterceptsAtY`。
    fn x_intercepts_at(&self, y: f64) -> Option<(f64, f64)> {
        if y < self.y || y > self.max_y() {
            return None;
        }
        if !self.is_rounded() {
            return Some((self.x, self.max_x()));
        }
        let intercept = |dy: f64, w: f64, h: f64| w * libm::sqrt((1. - (dy * dy) / (h * h)).max(0.));
        let tl = self.corner(0);
        let bl = self.corner(3);
        let min_x = if tl.2 > 0. && tl.3 > 0. && y >= tl.1 && y < tl.1 + tl.3 {
            tl.0 + tl.2 - intercept(tl.1 + tl.3 - y, tl.2, tl.3)
        } else if bl.2 > 0. && bl.3 > 0. && y >= bl.1 && y <= bl.1 + bl.3 {
            bl.0 + bl.2 - intercept(y - bl.1, bl.2, bl.3)
        } else {
            self.x
        };
        let tr = self.corner(1);
        let br = self.corner(2);
        let max_x = if tr.2 > 0. && tr.3 > 0. && y >= tr.1 && y < tr.1 + tr.3 {
            tr.0 + intercept(tr.1 + tr.3 - y, tr.2, tr.3)
        } else if br.2 > 0. && br.3 > 0. && y >= br.1 && y <= br.1 + br.3 {
            br.0 + intercept(y - br.1, br.2, br.3)
        } else {
            self.max_x()
        };
        Some((min_x, max_x))
    }

    /// Blink `BoxShape::GetExcludedInterval`（`self` 已含 shape-margin）。
    fn excluded_interval(&self, y1: f64, y2: f64) -> Option<(f64, f64)> {
        if self.w <= 0. && self.h <= 0. {
            return None;
        }
        if y2 < self.y || y1 >= self.max_y() {
            return None;
        }
        if !self.is_rounded() {
            return Some((self.x, self.max_x()));
        }
        let top_corner_max_y = (self.y + self.radii[0].1).max(self.y + self.radii[1].1);
        let bottom_corner_min_y =
            (self.max_y() - self.radii[3].1).min(self.max_y() - self.radii[2].1);
        if top_corner_max_y <= bottom_corner_min_y
            && y1 <= top_corner_max_y
            && y2 >= bottom_corner_min_y
        {
            return Some((self.x, self.max_x()));
        }
        let mut x1 = self.max_x();
        let mut x2 = self.x;
        if y1 <= self.y + self.radii[0].1 && y2 >= self.max_y() - self.radii[3].1 {
            x1 = self.x;
        }
        if y1 <= self.y + self.radii[1].1 && y2 >= self.max_y() - self.radii[2].1 {
            x2 = self.max_x();
        }
        for y in [y1, y2] {
            if let Some((a, b)) = self.x_intercepts_at(y) {
                x1 = x1.min(a);
                x2 = x2.max(b);
            }
        }
        (x1 <= x2).then_some((x1, x2))
    }
}

/// 椭圆在相对圆心高度 `y` 处的半宽（Blink `EllipseXIntercept`）。
fn ellipse_x_intercept(y: f64, rx: f64, ry: f64) -> f64 {
    if ry <= 0. {
        return 0.;
    }
    rx * libm::sqrt((1. - (y * y) / (ry * ry)).max(0.))
}

/// 线段在水平带 [y1, y2] 内的水平投影。
fn clipped_segment_x_range(a: (f64, f64), b: (f64, f64), y1: f64, y2: f64) -> Option<(f64, f64)> {
    let (min_y, max_y) = (a.1.min(b.1), a.1.max(b.1));
    if max_y < y1 || min_y > y2 {
        return None;
    }
    if (b.1 - a.1).abs() < 1e-12 {
        return Some((a.0.min(b.0), a.0.max(b.0)));
    }
    let x_at = |y: f64| a.0 + (b.0 - a.0) * (y - a.1) / (b.1 - a.1);
    let (lo, hi) = (min_y.max(y1), max_y.min(y2));
    let (xa, xb) = (x_at(lo), x_at(hi));
    Some((xa.min(xb), xa.max(xb)))
}

/// 以 `c` 为圆心、半径 `r` 的圆在水平带内的投影（Blink `ClippedCircleXRange`）。
fn clipped_circle_x_range(c: (f64, f64), r: f64, y1: f64, y2: f64) -> Option<(f64, f64)> {
    if y1 >= c.1 + r || y2 <= c.1 - r {
        return None;
    }
    if c.1 >= y1 && c.1 <= y2 {
        return Some((c.0 - r, c.0 + r));
    }
    let yi = if c.1 < y1 { y1 } else { y2 };
    let xi = ellipse_x_intercept(yi - c.1, r, r);
    Some((c.0 - xi, c.0 + xi))
}

fn unite(acc: Option<(f64, f64)>, v: Option<(f64, f64)>) -> Option<(f64, f64)> {
    match (acc, v) {
        (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1))),
        (a, b) => a.or(b),
    }
}

/// Blink `PolygonShape::GetExcludedInterval`。
fn polygon_interval(points: &[(f64, f64)], m: f64, y1: f64, y2: f64) -> Option<(f64, f64)> {
    let n = points.len();
    if n == 0 {
        return None;
    }
    let mut out = None;
    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        if a.1.max(b.1) < y1 - m || a.1.min(b.1) > y2 + m {
            continue;
        }
        if m <= 0. {
            out = unite(out, clipped_segment_x_range(a, b, y1, y2));
            continue;
        }
        // 边沿法线两侧各平移 shape-margin，再加两端顶点的圆，覆盖外扩后的轮廓。
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = libm::sqrt(dx * dx + dy * dy);
        if len > 0. {
            let (nx, ny) = (-dy / len * m, dx / len * m);
            for s in [1., -1.] {
                let pa = (a.0 + nx * s, a.1 + ny * s);
                let pb = (b.0 + nx * s, b.1 + ny * s);
                out = unite(out, clipped_segment_x_range(pa, pb, y1, y2));
            }
        }
        out = unite(out, clipped_circle_x_range(a, m, y1, y2));
        out = unite(out, clipped_circle_x_range(b, m, y1, y2));
    }
    out
}

/// 图片 alpha 形状：每个像素行一个区间（整数 CSS px），`y0` 为首行在外边距盒中的位置。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RasterIntervals {
    x0: f64,
    y0: f64,
    rows: Vec<Option<(i32, i32)>>,
}

impl RasterIntervals {
    /// Blink `RasterShapeIntervals::ComputeShapeMarginIntervals`：按整数圆把每行区间扩到相邻行。
    fn with_margin(&self, margin: f64) -> Self {
        let m = margin.floor().max(0.) as i32;
        if m == 0 {
            return self.clone();
        }
        let len = self.rows.len() as i32;
        let mut rows = vec![None; (len + 2 * m) as usize];
        // x_intercepts[d] = ⌊sqrt(m² − d²)⌋
        let intercepts: Vec<i32> = (0..=m)
            .map(|d| libm::sqrt(f64::from(m * m - d * d)).floor() as i32)
            .collect();
        for (y, row) in self.rows.iter().enumerate() {
            let Some((x1, x2)) = *row else { continue };
            for d in -m..=m {
                let dx = intercepts[d.unsigned_abs() as usize];
                let target = (y as i32 + d + m) as usize;
                let cur: Option<(i32, i32)> = rows[target];
                rows[target] = Some(match cur {
                    Some((a, b)) => (a.min(x1 - dx), b.max(x2 + dx)),
                    None => (x1 - dx, x2 + dx),
                });
            }
        }
        Self {
            x0: self.x0,
            y0: self.y0 - f64::from(m),
            rows,
        }
    }

    /// Blink `RasterShapeIntervals::GetExcludedInterval`：带内所有像素行区间的并。
    fn excluded_interval(&self, y1: f64, y2: f64) -> Option<(f64, f64)> {
        let len = self.rows.len() as i64;
        let a = ((y1 - self.y0).floor() as i64).clamp(0, len);
        let b = ((y2 - self.y0).floor() as i64).clamp(0, len);
        let mut out: Option<(i32, i32)> = None;
        for y in a..b.max(a + 1).min(len) {
            if let Some((x1, x2)) = self.rows[y as usize] {
                out = Some(match out {
                    Some((p, q)) => (p.min(x1), q.max(x2)),
                    None => (x1, x2),
                });
            }
        }
        out.map(|(x1, x2)| (self.x0 + f64::from(x1), self.x0 + f64::from(x2)))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Shape {
    Rounded(RoundedRect),
    Polygon(Vec<(f64, f64)>),
    Raster(RasterIntervals),
}

/// 一个浮动的形状（已含 shape-margin 的外扩信息）。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ShapeExclusion {
    shape: Shape,
    margin: f64,
}

impl ShapeExclusion {
    fn new(shape: Shape, margin: f64) -> Self {
        // 圆角矩形与图片在构造时就把 shape-margin 并进几何，多边形在求区间时处理。
        let shape = match shape {
            Shape::Rounded(r) => Shape::Rounded(r.constrain().outset(margin)),
            Shape::Raster(r) => Shape::Raster(r.with_margin(margin)),
            other => other,
        };
        Self { shape, margin }
    }

    /// 行带 [top, bottom)（外边距盒坐标）内被形状占据的水平区间；`None` 表示本行不受影响。
    pub(super) fn excluded_interval(&self, top: f64, bottom: f64) -> Option<(f64, f64)> {
        match &self.shape {
            Shape::Rounded(r) => r.excluded_interval(top, bottom),
            Shape::Polygon(p) => polygon_interval(p, self.margin, top, bottom),
            Shape::Raster(r) => r.excluded_interval(top, bottom),
        }
    }
}

/// 参照盒在外边距盒坐标中的矩形与各角半径。
fn reference_box(
    style: &ComputedStyle,
    which: ShapeBox,
    margin_box: (f64, f64),
) -> RoundedRect {
    let [mt, mr, mb, ml] = style.margin;
    let [bt, br, bb, bl] = style.border_width;
    let [pt, pr, pb, pl] = style.padding;
    // 边框盒的圆角半径：水平分量相对边框盒宽，垂直分量相对边框盒高。
    let border = RoundedRect {
        x: ml,
        y: mt,
        w: (margin_box.0 - ml - mr).max(0.),
        h: (margin_box.1 - mt - mb).max(0.),
        radii: [(0., 0.); 4],
    };
    let mut radii = [(0., 0.); 4];
    for (i, r) in style.border_radius.iter().enumerate() {
        radii[i] = (
            r[0].resolve(Some(border.w)).max(0.),
            r[1].resolve(Some(border.h)).max(0.),
        );
    }
    let border = RoundedRect { radii, ..border }.constrain();
    let shrink = |rect: &RoundedRect, [t, r, b, l]: [f64; 4]| -> RoundedRect {
        let mut radii = rect.radii;
        // 内缩后的角半径减去相邻两边的宽度（CSS Backgrounds 3 §5.2 内边距边曲线）。
        radii[0] = ((radii[0].0 - l).max(0.), (radii[0].1 - t).max(0.));
        radii[1] = ((radii[1].0 - r).max(0.), (radii[1].1 - t).max(0.));
        radii[2] = ((radii[2].0 - r).max(0.), (radii[2].1 - b).max(0.));
        radii[3] = ((radii[3].0 - l).max(0.), (radii[3].1 - b).max(0.));
        RoundedRect {
            x: rect.x + l,
            y: rect.y + t,
            w: (rect.w - l - r).max(0.),
            h: (rect.h - t - b).max(0.),
            radii,
        }
    };
    match which {
        ShapeBox::Border => border,
        ShapeBox::Padding => shrink(&border, [bt, br, bb, bl]),
        ShapeBox::Content => shrink(&shrink(&border, [bt, br, bb, bl]), [pt, pr, pb, pl]),
        ShapeBox::Margin => {
            // 外边距盒圆角：边框半径为正的角按外边距外扩，直角保持直角。
            let mut radii = border.radii;
            let grow = |r: f64, m: f64| if r > 0. { (r + m).max(0.) } else { 0. };
            radii[0] = (grow(radii[0].0, ml), grow(radii[0].1, mt));
            radii[1] = (grow(radii[1].0, mr), grow(radii[1].1, mt));
            radii[2] = (grow(radii[2].0, mr), grow(radii[2].1, mb));
            radii[3] = (grow(radii[3].0, ml), grow(radii[3].1, mb));
            RoundedRect {
                x: 0.,
                y: 0.,
                w: margin_box.0.max(0.),
                h: margin_box.1.max(0.),
                radii,
            }
        }
    }
}

/// 把 `<shape-radius>` 求成长度；`closest-side` / `farthest-side` 取圆心到参照盒边的距离。
fn radius_length(r: &ShapeRadius, center: f64, size: f64, reference_length: f64) -> f64 {
    match r {
        ShapeRadius::Length(l) => l.resolve(Some(reference_length)).max(0.),
        ShapeRadius::ClosestSide => center.abs().min((size - center).abs()),
        ShapeRadius::FarthestSide => center.abs().max((size - center).abs()),
    }
}

impl LayoutContext<'_> {
    /// 按浮动排版后的外边距盒尺寸求 `shape-outside` 几何；没有形状或图片无法解码时返回 `None`，
    /// 此时行盒按外边距盒避让。
    pub(super) fn float_shape(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        margin_box: (f64, f64),
    ) -> Option<ShapeExclusion> {
        let outside = style.shape.outside.as_deref()?;
        let reference_box_of = |which| reference_box(style, which, margin_box);
        let shape = match outside {
            ShapeOutside::Box(which) => Shape::Rounded(reference_box_of(*which)),
            ShapeOutside::Basic { shape, reference } => {
                let rb = reference_box_of(*reference);
                basic_shape_geometry(shape, &rb)
            }
            ShapeOutside::Image(url) => Shape::Raster(self.raster_shape(id, style, url, margin_box)?),
        };
        let reference_width = margin_box.0;
        let margin = style.shape.margin.resolve(Some(reference_width)).max(0.);
        Some(ShapeExclusion::new(shape, margin))
    }

    /// 图片形状：非替换元素的图片铺满参照盒（外边距盒），替换元素取其内容区（Blink
    /// `ShapeOutsideInfo::CreateShapeForImage`）。按 CSS px 栅格化后逐行取 alpha 大于阈值的像素。
    fn raster_shape(
        &self,
        id: NodeId,
        style: &ComputedStyle,
        url: &str,
        margin_box: (f64, f64),
    ) -> Option<RasterIntervals> {
        let [mt, mr, mb, ml] = style.margin;
        let [bt, br, bb, bl] = style.border_width;
        let [pt, pr, pb, pl] = style.padding;
        let (x0, y0, w, h) = if crate::images::is_replaced(self.dom.tag_name(id)) {
            (
                ml + bl + pl,
                mt + bt + pt,
                margin_box.0 - ml - mr - bl - br - pl - pr,
                margin_box.1 - mt - mb - bt - bb - pt - pb,
            )
        } else {
            (0., 0., margin_box.0, margin_box.1)
        };
        let (pw, ph) = (w.round(), h.round());
        if pw < 1. || ph < 1. {
            return None;
        }
        let image = crate::images::Image::from_data_url(url).ok()?;
        let pixmap = image.rasterize(pw as u32, ph as u32).ok()?;
        // Blink：alpha 严格大于 threshold × 255（截断成整数）才算形状内。
        let threshold = (style.shape.threshold.clamp(0., 1.) * 255.) as u8;
        let mut rows = Vec::with_capacity(ph as usize);
        for y in 0..pixmap.height() {
            let mut row: Option<(i32, i32)> = None;
            for x in 0..pixmap.width() {
                if pixmap.pixel(x, y).is_some_and(|p| p.alpha() > threshold) {
                    let x = x as i32;
                    row = Some(match row {
                        Some((a, _)) => (a, x + 1),
                        None => (x, x + 1),
                    });
                }
            }
            rows.push(row);
        }
        Some(RasterIntervals { x0, y0, rows })
    }
}

/// 在参照盒里求基本形状的几何（Blink `Shape::CreateShape`）。
fn basic_shape_geometry(shape: &BasicShape, rb: &RoundedRect) -> Shape {
    let (w, h) = (rb.w, rb.h);
    match shape {
        BasicShape::Circle { radius, center } => {
            let cx = center[0].resolve(w);
            let cy = center[1].resolve(h);
            // 百分比半径相对 sqrt(w² + h²) / sqrt(2)。
            let reference = libm::sqrt(w * w + h * h) / core::f64::consts::SQRT_2;
            let r = match radius {
                ShapeRadius::Length(l) => l.resolve(Some(reference)).max(0.),
                ShapeRadius::ClosestSide => cx.abs().min((w - cx).abs()).min(cy.abs()).min((h - cy).abs()),
                ShapeRadius::FarthestSide => cx.abs().max((w - cx).abs()).max(cy.abs()).max((h - cy).abs()),
            };
            Shape::Rounded(RoundedRect {
                x: rb.x + cx - r,
                y: rb.y + cy - r,
                w: 2. * r,
                h: 2. * r,
                radii: [(r, r); 4],
            })
        }
        BasicShape::Ellipse { radii, center } => {
            let cx = center[0].resolve(w);
            let cy = center[1].resolve(h);
            let rx = radius_length(&radii[0], cx, w, w);
            let ry = radius_length(&radii[1], cy, h, h);
            Shape::Rounded(RoundedRect {
                x: rb.x + cx - rx,
                y: rb.y + cy - ry,
                w: 2. * rx,
                h: 2. * ry,
                radii: [(rx, ry); 4],
            })
        }
        BasicShape::Inset { insets, radii } => {
            let t = insets[0].resolve(Some(h));
            let r = insets[1].resolve(Some(w));
            let b = insets[2].resolve(Some(h));
            let l = insets[3].resolve(Some(w));
            let mut out = [(0., 0.); 4];
            let (iw, ih) = ((w - l - r).max(0.), (h - t - b).max(0.));
            for (i, rr) in radii.iter().enumerate() {
                // inset 的圆角百分比相对参照盒（Blink 以内缩后的矩形求值）。
                out[i] = (rr[0].resolve(Some(iw)).max(0.), rr[1].resolve(Some(ih)).max(0.));
            }
            Shape::Rounded(RoundedRect {
                x: rb.x + l,
                y: rb.y + t,
                w: iw,
                h: ih,
                radii: out,
            })
        }
        BasicShape::Polygon { points } => Shape::Polygon(
            points
                .iter()
                .map(|[x, y]| (rb.x + x.resolve(Some(w)), rb.y + y.resolve(Some(h))))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circle_band_uses_nearest_chord() {
        // 半径 50 的圆，圆心 (50, 50)。
        let s = ShapeExclusion::new(
            Shape::Rounded(RoundedRect {
                x: 0.,
                y: 0.,
                w: 100.,
                h: 100.,
                radii: [(50., 50.); 4],
            }),
            0.,
        );
        assert_eq!(s.excluded_interval(40., 60.), Some((0., 100.)));
        let (a, b) = s.excluded_interval(0., 10.).unwrap();
        assert!((b - a - 60.).abs() < 1e-9, "y=10 处弦长 60，得到 {a}..{b}");
        assert_eq!(s.excluded_interval(100., 110.), None);
    }

    #[test]
    fn polygon_projection_and_margin() {
        let tri = vec![(0., 0.), (100., 0.), (0., 100.)];
        let s = ShapeExclusion::new(Shape::Polygon(tri.clone()), 0.);
        assert_eq!(s.excluded_interval(50., 60.), Some((0., 50.)));
        let m = ShapeExclusion::new(Shape::Polygon(tri), 10.);
        let (_, right) = m.excluded_interval(50., 60.).unwrap();
        assert!(right > 50. + 7., "外扩后右缘应向外移动，得到 {right}");
    }

    #[test]
    fn raster_rows_union_and_margin() {
        let r = RasterIntervals {
            x0: 0.,
            y0: 0.,
            rows: vec![Some((0, 10)), None, Some((5, 20))],
        };
        assert_eq!(r.excluded_interval(0., 3.), Some((0., 20.)));
        assert_eq!(r.excluded_interval(1., 2.), None);
        let m = r.with_margin(2.);
        assert_eq!(m.excluded_interval(-2., -1.), Some((0., 10.)));
        // 原第 1 行为空，由上下相邻行按 ⌊sqrt(2² − 1²)⌋ = 1 外扩后并入。
        assert_eq!(m.excluded_interval(1., 2.), Some((-1., 21.)));
    }
}
