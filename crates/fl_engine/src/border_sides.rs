//! 同色实线边框的 Blink 复杂路径：`BoxBorderPainter::Paint` 在快速路径不适用时（圆角且缺边、
//! 内框圆角互相重叠即 `!inner_.IsRenderable()`）逐边裁剪再绘制。
//!
//! 对照 Chromium `refs/branch-heads/8127`：
//! - `third_party/blink/renderer/core/paint/box_border_painter.cc`：`InitFromEdges`
//!   （`ClampWidth`）、`Paint`（外框圆角时 AA 裁到外框、内框可渲染且非空时 AA 裁掉内框）、
//!   `ComplexBorderInfo`（按透明度、线型、`kSidePriority` 上、下、右、左排序分组）、
//!   `PaintOpacityGroup`（半透明且含相邻边时 `BeginLayer`，成员改用不透明色）、`PaintSide`
//!   （`is_curved`：外框圆角且该边两端的内框圆角任一非零）、`PaintOneBorderSide`（曲线边按
//!   `ColorsMatchAtCorner` 取硬 / 软斜接，`ClipBorderSidePolygon` 后内框不可渲染时再裁掉
//!   `CalculateAdjustedInnerBorder`，`DrawCurvedBoxSide` 实线为 `FillRect(ToRoundedRect(outer))`；
//!   直边按 `ComputeMiter` / `MitersRequireClipping`，`DrawLineForBoxSide` → `DrawSolidBoxSide`
//!   的 `FillRect` 或 `FillQuad`）、`ClipBorderSidePolygon`（圆角为超椭圆曲率 2 时走四边形 /
//!   五边形算法：`edge_quad`、内角圆弧弦交点 `FindIntersection`、`bound_quad`、两端斜接不同时
//!   0.1 外延的两次裁剪）、`CalculateAdjustedInnerBorder`、`CalculateSideRect`；
//! - `.../core/paint/contoured_border_geometry.cc`：`PixelSnappedContouredInnerBorder`
//!   （外框整数矩形按整数边宽内缩，半径 `FloatRoundedRect::Radii::Outset` 逐维独立减边宽，
//!   `gfx::SizeF` 把不大于 8ε 的维度钳成 0）；
//! - `.../platform/geometry/float_rounded_rect.cc`：`IsRenderable`（容差 1.0001）；
//! - `.../platform/graphics/graphics_context.cc`：`ClipContouredRect`（非圆角改 `ClipRect`）、
//!   `ClipPath`、`FillRect`、`BeginLayer` → `saveLayerAlphaf`；`ui/gfx/geometry/line_f.h` 的
//!   `IntersectionWith`（叉积用 double、分母与参数落回 float）。
//!
//! 坐标：Blink 在 zoom-for-DSF 下按设备像素布局与绘制，`ToRoundedRect`、整数边宽、`DrawSolidBoxSide`
//! 的整数端点都在设备像素上取整，因此本模块把 CSS px 的输入乘 DPR 后在设备像素里构造全部几何，
//! CTM 为单位矩阵。边宽按 `StyleBuilderConverter::ConvertBorderWidth` 的设备像素吸附：
//! (0, 1) 取 1，其余向下取整。
use crate::layers;
use fl_aaa::{
    draw::{self, ClipOp, Paint, RasterClip},
    FillType, Path, RRect,
};
use tiny_skia::{Pixmap, Transform};

type Bounds = [f64; 4];
type Radii = [[f64; 2]; 4];

/// `BoxSide`：上、右、下、左（与 `BorderEdgeFlag` 的位序一致）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Side {
    Top = 0,
    Right = 1,
    Bottom = 2,
    Left = 3,
}

const ALL_EDGES: u8 = 0b1111;

fn flag(side: Side) -> u8 {
    1 << side as u8
}

/// `IncludesAdjacentEdges`：至少一条水平边与一条竖直边。
fn includes_adjacent_edges(flags: u8) -> bool {
    (flags & (flag(Side::Top) | flag(Side::Bottom))) != 0
        && (flags & (flag(Side::Left) | flag(Side::Right))) != 0
}

/// `MiterType`。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Miter {
    No,
    Soft,
    Hard,
}

/// `gfx::SizeF` 的维度钳制：不大于 `8 · FLT_EPSILON` 的值记为 0。
fn clamp_size(v: f32) -> f32 {
    const TRIVIAL: f32 = 8. * f32::EPSILON;
    if v > TRIVIAL {
        v
    } else {
        0.
    }
}

/// `gfx::PointF`。
#[derive(Clone, Copy, PartialEq, Debug)]
struct P {
    x: f32,
    y: f32,
}

fn p(x: f32, y: f32) -> P {
    P { x, y }
}

impl P {
    fn add(self, o: P) -> P {
        p(self.x + o.x, self.y + o.y)
    }
    fn sub(self, o: P) -> P {
        p(self.x - o.x, self.y - o.y)
    }
}

/// `gfx::CrossProduct(Vector2dF, Vector2dF)`：double 计算。
fn cross_d(a: P, b: P) -> f64 {
    f64::from(a.x) * f64::from(b.y) - f64::from(a.y) * f64::from(b.x)
}

/// `FindIntersection` → `gfx::LineF(p1, p2).IntersectionWith({d1, d2})`：平行时保持原值。
fn find_intersection(p1: P, p2: P, d1: P, d2: P, out: &mut P) {
    let a_len = p2.sub(p1);
    let b_len = d2.sub(d1);
    let denom = cross_d(a_len, b_len) as f32;
    if denom == 0. {
        return;
    }
    let param = (cross_d(d1.sub(p1), b_len) / f64::from(denom)) as f32;
    *out = p1.add(p(a_len.x * param, a_len.y * param));
}

/// `gfx::RectF`（宽高经 `gfx::SizeF` 钳制）。
#[derive(Clone, Copy, PartialEq, Debug)]
struct RectF {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl RectF {
    fn new(x: f32, y: f32, w: f32, h: f32) -> RectF {
        RectF {
            x,
            y,
            w: clamp_size(w),
            h: clamp_size(h),
        }
    }
    fn right(&self) -> f32 {
        self.x + self.w
    }
    fn bottom(&self) -> f32 {
        self.y + self.h
    }
    fn is_empty(&self) -> bool {
        self.w == 0. || self.h == 0.
    }
    fn ltrb(&self) -> [f32; 4] {
        [self.x, self.y, self.right(), self.bottom()]
    }
}

/// `gfx::Rect`（整数；宽高不小于 0）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct IRect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl IRect {
    fn right(&self) -> i32 {
        self.x.wrapping_add(self.w)
    }
    fn bottom(&self) -> i32 {
        self.y.wrapping_add(self.h)
    }
    /// `SetToRightSideRect`。
    fn set_to_right_side(&mut self, width: i32) {
        self.x = self.right().wrapping_sub(width);
        self.w = width.max(0);
    }
    /// `SetToBottomSideRect`。
    fn set_to_bottom_side(&mut self, width: i32) {
        self.y = self.bottom().wrapping_sub(width);
        self.h = width.max(0);
    }
    fn as_f32(&self) -> [f32; 4] {
        [
            self.x as f32,
            self.y as f32,
            self.right() as f32,
            self.bottom() as f32,
        ]
    }
}

/// `base::ClampRound`：四舍五入（远离零）后饱和。
fn clamp_round(v: f32) -> i32 {
    let r = v.round();
    if r.is_nan() {
        0
    } else {
        r.clamp(i32::MIN as f32, i32::MAX as f32) as i32
    }
}

/// `gfx::ToRoundedRect(RectF)`：四边各自取整后 `SetByBounds`。
fn to_rounded_rect(r: &RectF) -> IRect {
    let l = clamp_round(r.x);
    let t = clamp_round(r.y);
    let rr = clamp_round(r.right());
    let b = clamp_round(r.bottom());
    IRect {
        x: l,
        y: t,
        w: rr.wrapping_sub(l).max(0),
        h: b.wrapping_sub(t).max(0),
    }
}

/// `FloatRoundedRect`：四角半径按左上、右上、右下、左下存放（与 `SkRRect` 同序）。
#[derive(Clone, Copy, PartialEq, Debug)]
struct RoundedRect {
    rect: RectF,
    radii: [[f32; 2]; 4],
}

const TL: usize = 0;
const TR: usize = 1;
const BR: usize = 2;
const BL: usize = 3;

fn corner_is_zero(c: [f32; 2]) -> bool {
    c[0] == 0. && c[1] == 0.
}

impl RoundedRect {
    fn is_rounded(&self) -> bool {
        !self.radii.iter().all(|&c| corner_is_zero(c))
    }

    /// `FloatRoundedRect::IsRenderable`。
    fn is_renderable(&self) -> bool {
        const TOL: f32 = 1.0001;
        let r = &self.radii;
        r[TL][0] + r[TR][0] <= self.rect.w * TOL
            && r[BL][0] + r[BR][0] <= self.rect.w * TOL
            && r[TL][1] + r[BL][1] <= self.rect.h * TOL
            && r[TR][1] + r[BR][1] <= self.rect.h * TOL
    }

    /// `SkRRect(FloatRoundedRect)` → `setRectRadii`。
    fn sk(&self) -> RRect {
        RRect::new(self.rect.ltrb(), self.radii)
    }
}

/// 设备上的绘制上下文：目标位图、当前裁剪（`GraphicsContextStateSaver` 用克隆保存）与
/// 「设备像素几何 → 设备像素」的矩阵 `ts`（变换分组的 `xf`；没有分组时为单位矩阵）。
struct Ctx<'a> {
    target: &'a mut Pixmap,
    clip: RasterClip,
    ts: Transform,
}

impl Ctx<'_> {
    /// `GraphicsContext::ClipContouredRect(rect, op, kAntiAliased)`。
    fn clip_contoured(&mut self, r: &RoundedRect, op: ClipOp) {
        if !r.is_rounded() {
            self.clip.clip_rect(r.rect.ltrb(), self.ts, op, true);
        } else {
            self.clip.clip_rrect(&r.sk(), self.ts, op, true);
        }
    }

    /// `ClipPolygon`：`moveTo` + `lineTo`（不闭合），`ClipPath(path, aa)`。
    fn clip_polygon(&mut self, pts: &[P], aa: bool) {
        let mut path = Path::new();
        path.move_to(pts[0].x, pts[0].y);
        for q in &pts[1..] {
            path.line_to(q.x, q.y);
        }
        self.clip.clip_path(&path, self.ts, ClipOp::Intersect, aa);
    }

    /// `GraphicsContext::FillRect(gfx::Rect, color)`。
    fn fill_rect(&mut self, r: IRect, color: [u8; 4]) {
        let paint = Paint::solid(color, None);
        // 裁剪按同一 surface 的尺寸构造，fl_aaa 的缓冲长度检查恒通过。
        let _ = draw::draw_rect(
            self.target.data_mut(),
            &self.clip,
            r.as_f32(),
            &paint,
            self.ts,
        );
    }

    /// `FillQuad`：四点 `moveTo` / `lineTo` 的路径，抗锯齿填充。
    fn fill_quad(&mut self, q: [P; 4], color: [u8; 4]) {
        let mut path = Path::new();
        path.move_to(q[0].x, q[0].y);
        for v in &q[1..] {
            path.line_to(v.x, v.y);
        }
        let paint = Paint::solid(color, None);
        // 裁剪按同一 surface 的尺寸构造，fl_aaa 的缓冲长度检查恒通过。
        let _ = draw::draw_path(
            self.target.data_mut(),
            &self.clip,
            &path,
            FillType::WINDING,
            &paint,
            self.ts,
        );
    }
}

/// `StyleBuilderConverter::ConvertBorderWidth` 的设备像素吸附。
fn snap_width(css: f64, dpr: f64) -> i32 {
    let w = css * dpr;
    if w.is_nan() || w <= 0. {
        return 0;
    }
    if w < 1. {
        return 1;
    }
    w.floor().min(f64::from(i32::MAX)) as i32
}

/// 同色、同为实线的一组边框（一条 `box` 命令）。
struct Painter {
    outer: RoundedRect,
    inner: RoundedRect,
    /// 上、右、下、左的边宽（`BorderEdge::Width()`，经 `ClampWidth`）。
    widths: [i32; 4],
    visible: u8,
    is_rounded: bool,
    color: [u8; 4],
}

impl Painter {
    fn new(
        dpr: f64,
        bounds: Bounds,
        radii: Radii,
        css_widths: [f64; 4],
        color: [u8; 4],
    ) -> Painter {
        let [x, y, w, h] = bounds.map(|v| v * dpr);
        let outer_rect = RectF::new(x as f32, y as f32, w as f32, h as f32);
        let radii_dev =
            radii.map(|[a, b]| [clamp_size((a * dpr) as f32), clamp_size((b * dpr) as f32)]);
        let outer = RoundedRect {
            rect: outer_rect,
            radii: radii_dev,
        };
        let style_widths = css_widths.map(|v| snap_width(v, dpr));
        // PixelSnappedContouredInnerBorder：整数边宽内缩外框矩形（gfx::Rect::Inset 宽高不小于 0）。
        let [t, r, b, l] = style_widths;
        let inner_rect = RectF::new(
            outer_rect.x + l as f32,
            outer_rect.y + t as f32,
            (outer_rect.w - l as f32 - r as f32).max(0.),
            (outer_rect.h - t as f32 - b as f32).max(0.),
        );
        // Radii::Outset(−widths)：每个维度大于 0 才减，结果经 gfx::SizeF 钳制。
        let mut inner_radii = radii_dev;
        if outer.is_rounded() {
            let dims = [[l, t], [r, t], [r, b], [l, b]];
            for (c, d) in inner_radii.iter_mut().zip(dims) {
                for (v, w) in c.iter_mut().zip(d) {
                    if *v > 0. {
                        *v = clamp_size(*v + -(w as f32));
                    }
                }
            }
        } else {
            inner_radii = [[0.; 2]; 4];
        }
        let inner = RoundedRect {
            rect: inner_rect,
            radii: inner_radii,
        };
        // ClampWidth：边宽不超过外框的高（上、下）或宽（左、右）。
        let max_w = outer_rect.w as i32;
        let max_h = outer_rect.h as i32;
        let widths = [
            style_widths[0].min(max_h),
            style_widths[1].min(max_w),
            style_widths[2].min(max_h),
            style_widths[3].min(max_w),
        ];
        let mut visible = 0;
        for (i, &v) in style_widths.iter().enumerate() {
            if v > 0 {
                visible |= 1 << i;
            }
        }
        Painter {
            is_rounded: outer.is_rounded(),
            outer,
            inner,
            widths,
            visible,
            color,
        }
    }

    fn width(&self, side: Side) -> i32 {
        self.widths[side as usize]
    }

    fn renders(&self, side: Side) -> bool {
        self.visible & flag(side) != 0
    }

    /// `ColorsMatchAtCorner`：同色实线时只看相邻边是否渲染。
    fn colors_match_at_corner(&self, adjacent: Side) -> bool {
        self.renders(adjacent)
    }

    /// `ComputeMiter`（实线、同色）。
    fn compute_miter(&self, adjacent: Side, completed: u8) -> Miter {
        if self.width(adjacent) == 0 {
            return Miter::No;
        }
        // WillOverdraw：相邻边尚未画且为填满边框区域的线型。
        if completed & flag(adjacent) == 0 {
            return Miter::No;
        }
        if !self.colors_match_at_corner(adjacent) {
            return Miter::Soft;
        }
        // BorderStylesRequireMiter(实线, 实线) 为假。
        Miter::No
    }

    /// `BoxBorderPainter::Paint` 的复杂路径部分（调用方已确认快速路径不适用）。`base` 为当前
    /// 光栅裁剪；`bleed_clipping` 为 `BleedAvoidanceIsClipping`——外框裁剪已由
    /// `kBackgroundBleedClipLayer` 施加在整个图层上，这里不再裁外框。
    fn paint(&self, surface: &mut Pixmap, base: &RasterClip, ts: Transform, bleed_clipping: bool) {
        if self.visible == 0 || self.outer.rect.is_empty() {
            return;
        }
        let mut ctx = Ctx {
            clip: base.clone(),
            target: surface,
            ts,
        };
        if self.is_rounded {
            if !bleed_clipping {
                ctx.clip_contoured(&self.outer, ClipOp::Intersect);
            }
            if self.inner.is_renderable() && !self.inner.rect.is_empty() {
                ctx.clip_contoured(&self.inner, ClipOp::Difference);
            }
        }
        // ComplexBorderInfo：同色只有一个透明度组，组内按 kSidePriority（上、下、右、左）。
        let sides: Vec<Side> = [Side::Top, Side::Bottom, Side::Right, Side::Left]
            .into_iter()
            .filter(|&s| self.renders(s))
            .collect();
        let group_flags = sides.iter().fold(0, |f, &s| f | flag(s));
        // PaintOpacityGroup(index 0)：之后没有别的组，completed 从「缺失的边」开始。
        let mut completed = !self.visible & ALL_EDGES;
        let alpha = self.color[3];
        let needs_layer = alpha != 255 && includes_adjacent_edges(group_flags);
        if needs_layer {
            // BeginLayer(alpha)：成员用不透明色画进新图层，EndLayer 时按当前裁剪以图层透明度回写。
            let Some(mut layer) = Pixmap::new(ctx.target.width(), ctx.target.height()) else {
                return;
            };
            let opaque = [self.color[0], self.color[1], self.color[2], 255];
            {
                let mut lctx = Ctx {
                    target: &mut layer,
                    clip: ctx.clip.clone(),
                    ts,
                };
                for &s in &sides {
                    self.paint_side(&mut lctx, s, opaque, completed);
                    completed |= flag(s);
                }
            }
            layers::restore_layer(ctx.target, &layer, f64::from(alpha) / 255., &ctx.clip);
        } else {
            for &s in &sides {
                self.paint_side(&mut ctx, s, self.color, completed);
                completed |= flag(s);
            }
        }
    }

    /// `PaintSide`。
    fn paint_side(&self, ctx: &mut Ctx, side: Side, color: [u8; 4], completed: u8) {
        let mut side_rect = to_rounded_rect(&self.outer.rect);
        let ir = &self.inner.radii;
        let arcs = |a: usize, b: usize| !corner_is_zero(ir[a]) || !corner_is_zero(ir[b]);
        let (adj1, adj2, curved) = match side {
            Side::Top => (Side::Left, Side::Right, self.is_rounded && arcs(TL, TR)),
            Side::Bottom => (Side::Left, Side::Right, self.is_rounded && arcs(BL, BR)),
            Side::Left => (Side::Top, Side::Bottom, self.is_rounded && arcs(BL, TL)),
            Side::Right => (Side::Top, Side::Bottom, self.is_rounded && arcs(BR, TR)),
        };
        if !curved {
            let w = self.width(side);
            match side {
                Side::Top => side_rect.h = w.max(0),
                Side::Bottom => side_rect.set_to_bottom_side(w),
                Side::Left => side_rect.w = w.max(0),
                Side::Right => side_rect.set_to_right_side(w),
            }
        }
        self.paint_one_side(ctx, side_rect, side, adj1, adj2, curved, color, completed);
    }

    /// `PaintOneBorderSide`。
    #[allow(clippy::too_many_arguments)]
    fn paint_one_side(
        &self,
        ctx: &mut Ctx,
        side_rect: IRect,
        side: Side,
        adj1: Side,
        adj2: Side,
        curved: bool,
        color: [u8; 4],
        completed: u8,
    ) {
        if curved {
            let m1 = if self.colors_match_at_corner(adj1) {
                Miter::Hard
            } else {
                Miter::Soft
            };
            let m2 = if self.colors_match_at_corner(adj2) {
                Miter::Hard
            } else {
                Miter::Soft
            };
            let saved = ctx.clip.clone();
            self.clip_side_polygon(ctx, side, m1, m2);
            if !self.inner.is_renderable() {
                let adjusted = adjusted_inner_border(&self.inner, side);
                if !adjusted.rect.is_empty() {
                    ctx.clip_contoured(&adjusted, ClipOp::Difference);
                }
            }
            // DrawCurvedBoxSide（实线）：边宽为正时 FillRect(ToRoundedRect(outer))。
            if self.width(side) > 0 {
                ctx.fill_rect(to_rounded_rect(&self.outer.rect), color);
            }
            ctx.clip = saved;
            return;
        }
        let mut m1 = self.compute_miter(adj1, completed);
        let mut m2 = self.compute_miter(adj2, completed);
        // MitersRequireClipping：有硬斜接才裁剪（实线不要求多边形裁剪）。
        let should_clip = m1 == Miter::Hard || m2 == Miter::Hard;
        let saved = should_clip.then(|| ctx.clip.clone());
        if should_clip {
            self.clip_side_polygon(ctx, side, m1, m2);
            m1 = Miter::No;
            m2 = Miter::No;
        }
        let a1 = if m1 != Miter::No { self.width(adj1) } else { 0 };
        let a2 = if m2 != Miter::No { self.width(adj2) } else { 0 };
        draw_line_for_box_side(ctx, side_rect, side, color, a1, a2);
        if let Some(s) = saved {
            ctx.clip = s;
        }
    }

    /// `ClipBorderSidePolygon`（圆角曲率为 2，即超椭圆分支之外的四边形 / 五边形算法）。
    fn clip_side_polygon(&self, ctx: &mut Ctx, side: Side, first: Miter, second: Miter) {
        let (mut first, mut second) = (first, second);
        let ir = &self.inner.rect;
        let or = &self.outer.rect;
        let inner_points = [
            p(ir.x, ir.y),
            p(ir.right(), ir.y),
            p(ir.right(), ir.bottom()),
            p(ir.x, ir.bottom()),
        ];
        let outer_points = [
            p(or.x, or.y),
            p(or.right(), or.y),
            p(or.right(), or.bottom()),
            p(or.x, or.bottom()),
        ];
        const EXT: f32 = 1e-1;
        let radii = &self.inner.radii;
        let mut q: [P; 4];
        let mut pentagon: Option<[P; 5]> = None;
        let mut b1: P;
        let mut b2: P;
        let ext: P;
        match side {
            Side::Top => {
                q = [
                    outer_points[0],
                    inner_points[0],
                    inner_points[1],
                    outer_points[1],
                ];
                b1 = p(q[0].x, q[1].y);
                b2 = p(q[3].x, q[2].y);
                ext = p(-EXT, 0.);
                if !corner_is_zero(radii[TL]) {
                    let (e0, e1) = (q[0], q[1]);
                    find_intersection(
                        e0,
                        e1,
                        p(e1.x + radii[TL][0], e1.y),
                        p(e1.x, e1.y + radii[TL][1]),
                        &mut q[1],
                    );
                    b1.y = q[1].y;
                    b2.y = q[1].y;
                    if q[1].y > inner_points[2].y {
                        let (e0, e1) = (q[0], q[1]);
                        find_intersection(e0, e1, inner_points[3], inner_points[2], &mut q[1]);
                    }
                    if q[1].x > inner_points[2].x {
                        let (e0, e1) = (q[0], q[1]);
                        find_intersection(e0, e1, inner_points[1], inner_points[2], &mut q[1]);
                    }
                    if q[2].y < q[1].y && q[2].x > q[1].x {
                        pentagon = Some([q[0], q[1], p(q[2].x, q[1].y), q[2], q[3]]);
                    }
                }
                if !corner_is_zero(radii[TR]) {
                    let (e3, e2) = (q[3], q[2]);
                    find_intersection(
                        e3,
                        e2,
                        p(e2.x - radii[TR][0], e2.y),
                        p(e2.x, e2.y + radii[TR][1]),
                        &mut q[2],
                    );
                    if b1.y < q[2].y {
                        b1.y = q[2].y;
                        b2.y = q[2].y;
                    }
                    if q[2].y > inner_points[3].y {
                        let (e3, e2) = (q[3], q[2]);
                        find_intersection(e3, e2, inner_points[3], inner_points[2], &mut q[2]);
                    }
                    if q[2].x < inner_points[3].x {
                        let (e3, e2) = (q[3], q[2]);
                        find_intersection(e3, e2, inner_points[0], inner_points[3], &mut q[2]);
                    }
                    if q[2].y > q[1].y && q[2].x > q[1].x {
                        pentagon = Some([q[0], q[1], p(q[1].x, q[2].y), q[2], q[3]]);
                    }
                }
            }
            Side::Left => {
                std::mem::swap(&mut first, &mut second);
                q = [
                    outer_points[3],
                    inner_points[3],
                    inner_points[0],
                    outer_points[0],
                ];
                b1 = p(q[1].x, q[0].y);
                b2 = p(q[2].x, q[3].y);
                ext = p(0., EXT);
                if !corner_is_zero(radii[TL]) {
                    let (e3, e2) = (q[3], q[2]);
                    find_intersection(
                        e3,
                        e2,
                        p(e2.x + radii[TL][0], e2.y),
                        p(e2.x, e2.y + radii[TL][1]),
                        &mut q[2],
                    );
                    b1.x = q[2].x;
                    b2.x = q[2].x;
                    if q[2].y > inner_points[2].y {
                        let (e3, e2) = (q[3], q[2]);
                        find_intersection(e3, e2, inner_points[3], inner_points[2], &mut q[2]);
                    }
                    if q[2].x > inner_points[2].x {
                        let (e3, e2) = (q[3], q[2]);
                        find_intersection(e3, e2, inner_points[1], inner_points[2], &mut q[2]);
                    }
                    if q[2].y < q[1].y && q[2].x > q[1].x {
                        pentagon = Some([q[0], q[1], p(q[2].x, q[1].y), q[2], q[3]]);
                    }
                }
                if !corner_is_zero(radii[BL]) {
                    let (e0, e1) = (q[0], q[1]);
                    find_intersection(
                        e0,
                        e1,
                        p(e1.x + radii[BL][0], e1.y),
                        p(e1.x, e1.y - radii[BL][1]),
                        &mut q[1],
                    );
                    if b1.x < q[1].x {
                        b1.x = q[1].x;
                        b2.x = q[1].x;
                    }
                    if q[1].y < inner_points[1].y {
                        let (e0, e1) = (q[0], q[1]);
                        find_intersection(e0, e1, inner_points[0], inner_points[1], &mut q[1]);
                    }
                    if q[1].x > inner_points[1].x {
                        let (e0, e1) = (q[0], q[1]);
                        find_intersection(e0, e1, inner_points[1], inner_points[2], &mut q[1]);
                    }
                    if q[2].y < q[1].y && q[2].x < q[1].x {
                        pentagon = Some([q[0], q[1], p(q[1].x, q[2].y), q[2], q[3]]);
                    }
                }
            }
            Side::Bottom => {
                std::mem::swap(&mut first, &mut second);
                q = [
                    outer_points[2],
                    inner_points[2],
                    inner_points[3],
                    outer_points[3],
                ];
                b1 = p(q[0].x, q[1].y);
                b2 = p(q[3].x, q[2].y);
                ext = p(EXT, 0.);
                if !corner_is_zero(radii[BL]) {
                    let (e3, e2) = (q[3], q[2]);
                    find_intersection(
                        e3,
                        e2,
                        p(e2.x + radii[BL][0], e2.y),
                        p(e2.x, e2.y - radii[BL][1]),
                        &mut q[2],
                    );
                    b1.y = q[2].y;
                    b2.y = q[2].y;
                    if q[2].y < inner_points[1].y {
                        let (e3, e2) = (q[3], q[2]);
                        find_intersection(e3, e2, inner_points[0], inner_points[1], &mut q[2]);
                    }
                    if q[2].x > inner_points[1].x {
                        let (e3, e2) = (q[3], q[2]);
                        find_intersection(e3, e2, inner_points[1], inner_points[2], &mut q[2]);
                    }
                    if q[2].y < q[1].y && q[2].x < q[1].x {
                        pentagon = Some([q[0], q[1], p(q[1].x, q[2].y), q[2], q[3]]);
                    }
                }
                if !corner_is_zero(radii[BR]) {
                    let (e0, e1) = (q[0], q[1]);
                    find_intersection(
                        e0,
                        e1,
                        p(e1.x - radii[BR][0], e1.y),
                        p(e1.x, e1.y - radii[BR][1]),
                        &mut q[1],
                    );
                    if b1.y > q[1].y {
                        b1.y = q[1].y;
                        b2.y = q[1].y;
                    }
                    if q[1].y < inner_points[0].y {
                        let (e0, e1) = (q[0], q[1]);
                        find_intersection(e0, e1, inner_points[0], inner_points[1], &mut q[1]);
                    }
                    if q[1].x < inner_points[0].x {
                        let (e0, e1) = (q[0], q[1]);
                        find_intersection(e0, e1, inner_points[0], inner_points[3], &mut q[1]);
                    }
                    if q[2].x < q[1].x && q[2].y > q[1].y {
                        pentagon = Some([q[0], q[1], p(q[2].x, q[1].y), q[2], q[3]]);
                    }
                }
            }
            Side::Right => {
                q = [
                    outer_points[1],
                    inner_points[1],
                    inner_points[2],
                    outer_points[2],
                ];
                b1 = p(q[1].x, q[0].y);
                b2 = p(q[2].x, q[3].y);
                ext = p(0., -EXT);
                if !corner_is_zero(radii[TR]) {
                    let (e0, e1) = (q[0], q[1]);
                    find_intersection(
                        e0,
                        e1,
                        p(e1.x - radii[TR][0], e1.y),
                        p(e1.x, e1.y + radii[TR][1]),
                        &mut q[1],
                    );
                    b1.x = q[1].x;
                    b2.x = q[1].x;
                    if q[1].y > inner_points[3].y {
                        let (e0, e1) = (q[0], q[1]);
                        find_intersection(e0, e1, inner_points[3], inner_points[2], &mut q[1]);
                    }
                    if q[1].x < inner_points[3].x {
                        let (e0, e1) = (q[0], q[1]);
                        find_intersection(e0, e1, inner_points[0], inner_points[3], &mut q[1]);
                    }
                    if q[2].y > q[1].y && q[2].x > q[1].x {
                        pentagon = Some([q[0], q[1], p(q[1].x, q[2].y), q[2], q[3]]);
                    }
                }
                if !corner_is_zero(radii[BR]) {
                    let (e3, e2) = (q[3], q[2]);
                    find_intersection(
                        e3,
                        e2,
                        p(e2.x - radii[BR][0], e2.y),
                        p(e2.x, e2.y - radii[BR][1]),
                        &mut q[2],
                    );
                    if b1.x > q[2].x {
                        b1.x = q[2].x;
                        b2.x = q[2].x;
                    }
                    if q[2].y < inner_points[0].y {
                        let (e3, e2) = (q[3], q[2]);
                        find_intersection(e3, e2, inner_points[0], inner_points[1], &mut q[2]);
                    }
                    if q[2].x < inner_points[0].x {
                        let (e3, e2) = (q[3], q[2]);
                        find_intersection(e3, e2, inner_points[0], inner_points[3], &mut q[2]);
                    }
                    if q[2].x < q[1].x && q[2].y > q[1].y {
                        pentagon = Some([q[0], q[1], p(q[2].x, q[1].y), q[2], q[3]]);
                    }
                }
            }
        }
        if first == second {
            let aa = first == Miter::Soft;
            match pentagon {
                Some(pent) if !self.inner.is_renderable() => ctx.clip_polygon(&pent, aa),
                _ => ctx.clip_polygon(&q, aa),
            }
            return;
        }
        // 两端斜接的抗锯齿设置不同：各用一个夹裁剪（包围盒三边 + 斜接边），沿斜接方向外延 0.1。
        if first != Miter::No {
            // clipping_quad[1] 默认构造为原点，平行时保持。
            let mut c1 = p(0., 0.);
            find_intersection(q[0], q[1], b1, b2, &mut c1);
            let quad = [q[0].add(ext), c1.add(ext), b2, q[3]];
            ctx.clip_polygon(&quad, first == Miter::Soft);
        }
        if second != Miter::No {
            let mut c2 = p(0., 0.);
            find_intersection(q[2], q[3], b1, b2, &mut c2);
            let quad = [q[0], b1, c2.sub(ext), q[3].sub(ext)];
            ctx.clip_polygon(&quad, second == Miter::Soft);
        }
    }
}

/// `CalculateAdjustedInnerBorder`（圆角曲率为超椭圆时）：把内框扩成该边上半径都放得下的圆角矩形，
/// 对边两角的半径清零。
fn adjusted_inner_border(inner: &RoundedRect, side: Side) -> RoundedRect {
    let mut radii = inner.radii;
    let mut r = inner.rect;
    let set_w = |r: &mut RectF, w: f32| r.w = clamp_size(w);
    let set_h = |r: &mut RectF, h: f32| r.h = clamp_size(h);
    match side {
        Side::Top => {
            let overshoot = radii[TL][0] + radii[TR][0] - r.w;
            if overshoot > 0.1 {
                let w = r.w + overshoot;
                set_w(&mut r, w);
                if radii[TL][0] == 0. {
                    r.x += -overshoot;
                }
            }
            radii[BL] = [0., 0.];
            radii[BR] = [0., 0.];
            let max_r = radii[TL][1].max(radii[TR][1]);
            if max_r > r.h {
                set_h(&mut r, max_r);
            }
        }
        Side::Bottom => {
            let overshoot = radii[BL][0] + radii[BR][0] - r.w;
            if overshoot > 0.1 {
                let w = r.w + overshoot;
                set_w(&mut r, w);
                if radii[BL][0] == 0. {
                    r.x += -overshoot;
                }
            }
            radii[TL] = [0., 0.];
            radii[TR] = [0., 0.];
            let max_r = radii[BL][1].max(radii[BR][1]);
            if max_r > r.h {
                r.y += r.h - max_r;
                set_h(&mut r, max_r);
            }
        }
        Side::Left => {
            let overshoot = radii[TL][1] + radii[BL][1] - r.h;
            if overshoot > 0.1 {
                let h = r.h + overshoot;
                set_h(&mut r, h);
                if radii[TL][1] == 0. {
                    r.y += -overshoot;
                }
            }
            radii[TR] = [0., 0.];
            radii[BR] = [0., 0.];
            let max_r = radii[TL][0].max(radii[BL][0]);
            if max_r > r.w {
                set_w(&mut r, max_r);
            }
        }
        Side::Right => {
            let overshoot = radii[TR][1] + radii[BR][1] - r.h;
            if overshoot > 0.1 {
                let h = r.h + overshoot;
                set_h(&mut r, h);
                if radii[TR][1] == 0. {
                    r.y += -overshoot;
                }
            }
            radii[TL] = [0., 0.];
            radii[BL] = [0., 0.];
            let max_r = radii[TR][0].max(radii[BR][0]);
            if max_r > r.w {
                r.x += r.w - max_r;
                set_w(&mut r, max_r);
            }
        }
    }
    RoundedRect { rect: r, radii }
}

/// `DrawLineForBoxSide`（实线）→ `DrawSolidBoxSide`。
fn draw_line_for_box_side(ctx: &mut Ctx, r: IRect, side: Side, color: [u8; 4], a1: i32, a2: i32) {
    let (x1, y1, x2, y2) = (r.x, r.y, r.right(), r.bottom());
    let (thickness, length) = match side {
        Side::Top | Side::Bottom => (y2.wrapping_sub(y1), x2.wrapping_sub(x1)),
        Side::Left | Side::Right => (x2.wrapping_sub(x1), y2.wrapping_sub(y1)),
    };
    if length <= 0 || thickness <= 0 {
        return;
    }
    if a1 == 0 && a2 == 0 {
        ctx.fill_rect(
            IRect {
                x: x1,
                y: y1,
                w: x2.wrapping_sub(x1),
                h: y2.wrapping_sub(y1),
            },
            color,
        );
        return;
    }
    let f = |v: i32| v as f32;
    let quad = match side {
        Side::Top => [
            p(f(x1.wrapping_add((-a1).max(0))), f(y1)),
            p(f(x1.wrapping_add(a1.max(0))), f(y2)),
            p(f(x2.wrapping_sub(a2.max(0))), f(y2)),
            p(f(x2.wrapping_sub((-a2).max(0))), f(y1)),
        ],
        Side::Bottom => [
            p(f(x1.wrapping_add(a1.max(0))), f(y1)),
            p(f(x1.wrapping_add((-a1).max(0))), f(y2)),
            p(f(x2.wrapping_sub((-a2).max(0))), f(y2)),
            p(f(x2.wrapping_sub(a2.max(0))), f(y1)),
        ],
        Side::Left => [
            p(f(x1), f(y1.wrapping_add((-a1).max(0)))),
            p(f(x1), f(y2.wrapping_sub((-a2).max(0)))),
            p(f(x2), f(y2.wrapping_sub(a2.max(0)))),
            p(f(x2), f(y1.wrapping_add(a1.max(0)))),
        ],
        Side::Right => [
            p(f(x1), f(y1.wrapping_add(a1.max(0)))),
            p(f(x1), f(y2.wrapping_sub(a2.max(0)))),
            p(f(x2), f(y2.wrapping_sub((-a2).max(0)))),
            p(f(x2), f(y1.wrapping_add((-a1).max(0)))),
        ],
    };
    ctx.fill_quad(quad, color);
}

/// 内框（Blink 语义）是否可渲染；`layers::border` 用它判断快速路径是否成立。
pub(crate) fn inner_is_renderable(
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    widths: [f64; 4],
) -> bool {
    Painter::new(dpr, bounds, radii, widths, [0, 0, 0, 255])
        .inner
        .is_renderable()
}

/// 走 `BoxBorderPainter` 复杂路径画一组同色实线边框。输入为 CSS px（或已吸附的设备像素，
/// 此时 `dpr` 为 1），宽度顺序上、右、下、左；几何乘 `dpr` 后再经 `xf`（变换分组的矩阵）映射到
/// 设备。`clip` 为当前光栅裁剪，`bleed_clipping` 见
/// `Painter::paint`。
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_complex(
    surface: &mut Pixmap,
    clip: &RasterClip,
    dpr: f64,
    xf: Transform,
    bounds: Bounds,
    radii: Radii,
    widths: [f64; 4],
    color: [u8; 4],
    bleed_clipping: bool,
) {
    if color[3] == 0 {
        return;
    }
    Painter::new(dpr, bounds, radii, widths, color).paint(surface, clip, xf, bleed_clipping);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(p: &Pixmap, x: u32, y: u32) -> u8 {
        p.pixel(x, y).unwrap().alpha()
    }

    #[test]
    fn inner_radii_shrink_per_dimension() {
        // 半径 (10, 4)、上边 6、左边 2：x 维 10 − 2 = 8，y 维 4 − 6 → 钳成 0。
        let pt = Painter::new(
            1.,
            [0., 0., 40., 40.],
            [[10., 4.]; 4],
            [6., 2., 6., 2.],
            [0, 0, 0, 255],
        );
        assert_eq!(pt.inner.radii[TL], [8., 0.]);
        assert_eq!(pt.inner.rect, RectF::new(2., 6., 36., 28.));
    }

    #[test]
    fn find_intersection_keeps_value_on_parallel_lines() {
        let mut out = p(7., 7.);
        find_intersection(p(0., 0.), p(1., 0.), p(0., 1.), p(1., 1.), &mut out);
        assert_eq!(out, p(7., 7.));
        find_intersection(p(0., 0.), p(2., 2.), p(0., 2.), p(2., 0.), &mut out);
        assert_eq!(out, p(1., 1.));
    }

    #[test]
    fn rounded_top_only_border_stays_inside_the_top_band() {
        // 只有上边（宽 4）、四角半径 8：上边是曲线边，软斜接（相邻边不渲染），裁剪多边形
        // 从外角连到内角圆弧弦的交点，左右两侧向下延伸的部分被内角弦截掉。
        let mut s = Pixmap::new(40, 40).unwrap();
        paint_complex(
            &mut s,
            &RasterClip::device(40, 40),
            1.,
            Transform::identity(),
            [4., 4., 32., 32.],
            [[8., 8.]; 4],
            [4., 0., 0., 0.],
            [0, 0, 255, 255],
            false,
        );
        // 上沿中段整像素在边框内。
        assert_eq!(alpha(&s, 20, 5), 255);
        // 内框以下不画。
        assert_eq!(alpha(&s, 20, 9), 0);
        // 底边与左右边缺失。
        assert_eq!(alpha(&s, 20, 35), 0);
        assert_eq!(alpha(&s, 5, 20), 0);
    }

    #[test]
    fn three_sided_rounded_border_draws_curved_sides() {
        let mut s = Pixmap::new(40, 40).unwrap();
        paint_complex(
            &mut s,
            &RasterClip::device(40, 40),
            1.,
            Transform::identity(),
            [4., 4., 32., 32.],
            [[10., 10.]; 4],
            [3., 3., 0., 3.],
            [255, 0, 0, 255],
            false,
        );
        assert_eq!(alpha(&s, 20, 5), 255);
        assert_eq!(alpha(&s, 5, 20), 255);
        assert_eq!(alpha(&s, 34, 20), 255);
        assert_eq!(alpha(&s, 20, 35), 0);
        assert_eq!(alpha(&s, 20, 20), 0);
    }

    #[test]
    fn translucent_adjacent_sides_go_through_one_layer() {
        // 半透明、上边与左边相邻：在一个图层里以不透明色画，角上不会重叠加深。
        let mut s = Pixmap::new(40, 40).unwrap();
        paint_complex(
            &mut s,
            &RasterClip::device(40, 40),
            1.,
            Transform::identity(),
            [4., 4., 32., 32.],
            [[8., 8.]; 4],
            [4., 0., 0., 4.],
            [0, 0, 0, 128],
            false,
        );
        let corner = alpha(&s, 7, 7);
        let edge = alpha(&s, 20, 5);
        assert!(corner <= edge);
        assert_eq!(edge, 128);
    }

    #[test]
    fn clip_layer_bleed_skips_the_outer_clip() {
        // kBackgroundBleedClipLayer：外框裁剪已在图层上，复杂路径不再裁外框。只有上边、
        // 半径 8：不裁外框时左上角外侧（圆弧之外）的像素也会被上边的条带画到。
        let mut clipped = Pixmap::new(40, 40).unwrap();
        let mut unclipped = Pixmap::new(40, 40).unwrap();
        let device = RasterClip::device(40, 40);
        let args = (
            [4., 4., 32., 32.],
            [[8., 8.]; 4],
            [4., 0., 0., 0.],
            [0, 0, 255, 255],
        );
        paint_complex(
            &mut clipped,
            &device,
            1.,
            Transform::identity(),
            args.0,
            args.1,
            args.2,
            args.3,
            false,
        );
        paint_complex(
            &mut unclipped,
            &device,
            1.,
            Transform::identity(),
            args.0,
            args.1,
            args.2,
            args.3,
            true,
        );
        assert_eq!(alpha(&clipped, 4, 4), 0);
        assert!(alpha(&unclipped, 5, 5) > alpha(&clipped, 5, 5));
        assert_eq!(alpha(&unclipped, 20, 5), alpha(&clipped, 20, 5));
    }
}
