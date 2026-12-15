//! Blink BoxBorderPainter 的通用路径（快速路径之外的全部非实线边框）：
//! - `ComplexBorderInfo`：可见边按（透明度、`kStylePriority`、`kSidePriority`）排序并按透明度分组；
//! - `PaintOpacityGroup`：自透明度最高的组向内嵌套透明图层，最内层（透明度最低）先画；
//! - `PaintSide` / `PaintOneBorderSide`：圆角且需要内轮廓细节时沿路径画（`DrawBoxSideFromPath`），
//!   否则按整数边矩形画（`DrawLineForBoxSide`）；
//! - `ComputeMiter` / `ColorsMatchAtCorner` / `ClipBorderSidePolygon`：斜接用多边形裁剪表达，
//!   硬斜接不抗锯齿，软斜接抗锯齿；两端斜接不同时分两次裁剪，各沿斜接方向外延 0.1 像素；
//! - `DrawSolidBoxSide` / `DrawDoubleBoxSide` / `DrawRidgeOrGrooveBoxSide`：直边的梯形、双线
//!   三分与 groove / ridge 的内外两半（inset / outset 明暗）；
//! - `DrawDashedDottedBoxSideFromPath` / `DrawDoubleBoxSideFromPath` /
//!   `DrawRidgeGrooveBoxSideFromPath`：圆角边沿中线描虚线、按条带圆角矩形裁剪双线与两半。
//!
//! 几何全部在设备像素中计算，写入帧时除以 DPR。多边形与描边用 fl-display/2 的 `push_path`、
//! `push_outside` 与 `stroke`。
//! https://chromium.googlesource.com/chromium/src/+/158.0.8127.88/third_party/blink/renderer/core/paint/box_border_painter.cc
use super::border_line::{dash_effect, stroke_is_dashed, BorderEdge, BorderLine, SIDE_PRIORITY};
use super::border_measure::round_rect_length;
use super::{Clip, Command, FillRule, PathVerb, Radii, Scene};
use crate::fragments::Rect;
use crate::style::inset_radii;

const TOP: usize = 0;
const RIGHT: usize = 1;
const BOTTOM: usize = 2;
const LEFT: usize = 3;

/// Blink `MiterType`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Miter {
    /// 不斜接：相邻边会覆盖这个角，或不需要斜接。
    None,
    /// 抗锯齿斜接（颜色在角上变化）。
    Soft,
    /// 不抗锯齿斜接（同色但线型要求斜接，避免抗锯齿留缝）。
    Hard,
}

fn flag(side: usize) -> u8 {
    1 << side
}

/// Blink `IncludesAdjacentEdges`。
fn includes_adjacent(flags: u8) -> bool {
    (0..4).any(|i| {
        let pair = flag(i) | flag((i + 1) % 4);
        flags & pair == pair
    })
}

/// 两个相邻边：上、下边为（左、右），左、右边为（上、下），与 Blink `PaintSide` 的参数顺序一致。
fn adjacent(side: usize) -> (usize, usize) {
    if side % 2 == 0 {
        (LEFT, RIGHT)
    } else {
        (TOP, BOTTOM)
    }
}

/// LayoutUnit 的四舍五入（向正无穷进位），即 `ToPixelSnappedRect` 对每条边的取整。
fn snap(v: f64) -> f64 {
    (v + 0.5).floor()
}

/// Blink `FindIntersection`：直线 p1p2 与 d1d2 的交点，平行时返回 `None`。
fn intersection(p1: [f32; 2], p2: [f32; 2], d1: [f32; 2], d2: [f32; 2]) -> Option<[f32; 2]> {
    let px_length = p2[0] - p1[0];
    let py_length = p2[1] - p1[1];
    let dx_length = d2[0] - d1[0];
    let dy_length = d2[1] - d1[1];
    let denom = px_length * dy_length - py_length * dx_length;
    if denom == 0. {
        return None;
    }
    let param = ((d1[0] - p1[0]) * dy_length - (d1[1] - p1[1]) * dx_length) / denom;
    Some([p1[0] + param * px_length, p1[1] + param * py_length])
}

/// 一个透明度分组（Blink `OpacityGroup`）。
struct Group {
    alpha: u8,
    sides: Vec<usize>,
    flags: u8,
}

/// 设备像素中的边框几何与四条边。`edges` 的线型已按设备宽度求过有效线型。
pub(super) struct ComplexBorder {
    /// 外框 `[l, t, r, b]`，设备像素整数。
    pub(super) outer: [i64; 4],
    /// 各边设备像素宽度（上、右、下、左），已不超过外框。
    pub(super) widths: [i64; 4],
    pub(super) edges: [BorderEdge; 4],
    /// Blink `BorderEdge::ShouldRender`。
    pub(super) visible: [bool; 4],
    /// 外框圆角，设备像素。
    pub(super) radii: Radii,
    pub(super) scale: f64,
}

impl ComplexBorder {
    fn inner(&self) -> [i64; 4] {
        let [l, t, r, b] = self.outer;
        let [wt, wr, wb, wl] = self.widths;
        [l + wl, t + wt, r - wr, b - wb]
    }

    fn inner_radii(&self) -> Radii {
        inset_radii(self.radii, self.widths.map(|w| w as f64))
    }

    fn rounded(&self) -> bool {
        self.radii.iter().any(|&[x, y]| x > 0. && y > 0.)
    }

    /// Blink `inner_.IsRenderable()`：与绘制端的边框复杂路径、frame 的单次绘制 op 判断共用
    /// `paint_hints::inner_is_renderable`（`PixelSnappedContouredInnerBorder` 的内框：半径按
    /// `Radii::Outset` 逐维减边宽，`FloatRoundedRect::IsRenderable` 带 1.0001 容差）。几何已在
    /// 设备像素里，`dpr` 取 1。
    pub(super) fn inner_renderable(&self) -> bool {
        let [l, t, r, b] = self.outer.map(|v| v as f64);
        crate::paint_hints::inner_is_renderable(
            1.,
            [l, t, r - l, b - t],
            self.radii,
            self.widths.map(|w| w as f64),
        )
    }

    fn css(&self, v: f64) -> f64 {
        v / self.scale
    }

    fn css_rect(&self, [l, t, r, b]: [f64; 4]) -> Rect {
        Rect {
            x: self.css(l),
            y: self.css(t),
            width: self.css(r - l),
            height: self.css(b - t),
        }
    }

    fn css_radii(&self, radii: Radii) -> Radii {
        radii.map(|corner| corner.map(|v| self.css(v)))
    }

    /// Blink `RoundedBorderGeometry::PixelSnappedRoundedBorderWithOutsets`：外框按 `insets`
    /// （向内为正）收缩后逐边取整，半径按未取整的收缩量缩小。返回设备像素矩形与半径。
    fn inset_round_rect(&self, insets: [f64; 4]) -> ([f64; 4], Radii) {
        let [l, t, r, b] = self.outer.map(|v| v as f64);
        let [it, ir, ib, il] = insets;
        (
            [snap(l + il), snap(t + it), snap(r - ir), snap(b - ib)],
            inset_radii(self.radii, insets),
        )
    }

    fn clip(&self, (rect, radii): ([f64; 4], Radii)) -> Clip {
        Clip {
            rect: self.css_rect(rect),
            radii: self.css_radii(radii),
            transform: None,
        }
    }

    /// Blink `ColorsMatchAtCorner`。
    fn colors_match_at_corner(&self, side: usize, adjacent: usize) -> bool {
        if !self.visible[adjacent] {
            return false;
        }
        let (edge, other) = (self.edges[side], self.edges[adjacent]);
        if edge.color != other.color {
            return false;
        }
        !unmatched_colors_at_corner(edge, other)
    }

    /// Blink `WillOverdraw`：相邻边尚未画、且线型铺满边带时，它会覆盖这个角。
    fn will_overdraw(&self, adjacent: usize, completed: u8) -> bool {
        completed & flag(adjacent) == 0 && self.edges[adjacent].line.fills_area()
    }

    /// Blink `ComputeMiter`。
    fn compute_miter(&self, side: usize, adjacent: usize, completed: u8) -> Miter {
        if self.widths[adjacent] <= 0 {
            return Miter::None;
        }
        if self.will_overdraw(adjacent, completed) {
            return Miter::None;
        }
        if !self.colors_match_at_corner(side, adjacent) {
            return Miter::Soft;
        }
        if styles_require_miter(self.edges[side], self.edges[adjacent]) {
            return Miter::Hard;
        }
        Miter::None
    }

    /// Blink `BoxBorderPainter::Paint` 的通用路径。
    pub(super) fn paint(&self, scene: &mut Scene) {
        let [l, t, r, b] = self.outer;
        if r <= l || b <= t || !self.visible.iter().any(|&v| v) {
            return;
        }
        let mut layers = 0;
        if self.rounded() {
            // 圆角边框先裁到外轮廓之内、内轮廓之外。
            let outer = self.outer.map(|v| v as f64);
            scene.commands.push(Command::Push {
                opacity: 1.,
                clip: Some(self.clip((outer, self.radii))),
                fold: false,
                transformed: false,
            });
            layers += 1;
            let [il, it, ir, ib] = self.inner();
            if self.inner_renderable() && ir > il && ib > it {
                let inner = [il, it, ir, ib].map(|v| v as f64);
                scene.commands.push(Command::PushOutside {
                    clip: self.clip((inner, self.inner_radii())),
                });
                layers += 1;
            }
        }
        let groups = self.groups();
        self.paint_group(scene, &groups, 0, 1.);
        for _ in 0..layers {
            scene.pop_layer();
        }
    }

    /// Blink `ComplexBorderInfo`：可见边排序后按透明度递增分组。
    fn groups(&self) -> Vec<Group> {
        let mut sides: Vec<usize> = (0..4).filter(|&i| self.visible[i]).collect();
        sides.sort_by_key(|&i| {
            let edge = self.edges[i];
            (edge.color[3], edge.line.priority(), SIDE_PRIORITY[i])
        });
        let mut groups: Vec<Group> = Vec::new();
        for side in sides {
            let alpha = self.edges[side].color[3];
            match groups.last_mut() {
                Some(group) if group.alpha == alpha => {
                    group.sides.push(side);
                    group.flags |= flag(side);
                }
                _ => groups.push(Group {
                    alpha,
                    sides: vec![side],
                    flags: flag(side),
                }),
            }
        }
        groups
    }

    /// Blink `PaintOpacityGroup`。返回已画完的边（不可见的边视为已画完）。
    fn paint_group(
        &self,
        scene: &mut Scene,
        groups: &[Group],
        index: usize,
        mut effective_opacity: f32,
    ) -> u8 {
        let visible_set = (0..4)
            .filter(|&i| self.visible[i])
            .fold(0, |set, i| set | flag(i));
        if index >= groups.len() {
            return !visible_set & 0xF;
        }
        // 分组按透明度递增排列，图层按透明度递减嵌套，所以倒序取。
        let group = &groups[groups.len() - index - 1];
        // 补偿祖先透明图层（下面若不开图层时用）。C++ 的 unsigned 除以 float 再截断。
        let mut paint_alpha = (f32::from(group.alpha) / effective_opacity).min(255.) as u8;
        // 最底层的组没有相邻边时组内不会重叠，可以不开图层。
        let needs_layer =
            group.alpha != 255 && (includes_adjacent(group.flags) || index + 1 < groups.len());
        if needs_layer {
            let group_opacity = f32::from(group.alpha) / 255.;
            scene.commands.push(Command::Push {
                opacity: f64::from(group_opacity / effective_opacity),
                clip: None,
                fold: false,
                transformed: false,
            });
            effective_opacity = group_opacity;
            // 组透明度由图层施加，组内用不透明画笔。
            paint_alpha = 255;
        }
        let mut completed = self.paint_group(scene, groups, index + 1, effective_opacity);
        for &side in &group.sides {
            self.paint_side(scene, side, paint_alpha, completed);
            completed |= flag(side);
        }
        if needs_layer {
            scene.pop_layer();
        }
        completed
    }

    /// Blink `PaintSide` + `PaintOneBorderSide`。
    fn paint_side(&self, scene: &mut Scene, side: usize, alpha: u8, completed: u8) {
        let edge = self.edges[side];
        let [r, g, b, _] = edge.color;
        let color = [r, g, b, alpha];
        let [x0, y0, x1, y1] = self.outer;
        let width = self.widths[side];
        let side_rect = match side {
            TOP => [x0, y0, x1, y0 + width],
            RIGHT => [x1 - width, y0, x1, y1],
            BOTTOM => [x0, y1 - width, x1, y1],
            _ => [x0, y0, x0 + width, y1],
        };
        let inner_radii = self.inner_radii();
        let (c1, c2) = match side {
            TOP => (0, 1),
            RIGHT => (1, 2),
            BOTTOM => (3, 2),
            _ => (0, 3),
        };
        let arcs = |c: usize| inner_radii[c] != [0.; 2];
        let inner_detail = matches!(
            edge.line,
            BorderLine::Double | BorderLine::Groove | BorderLine::Ridge
        );
        let use_path = self.rounded() && (inner_detail || arcs(c1) || arcs(c2));
        let (adjacent1, adjacent2) = adjacent(side);
        if use_path {
            let miter = |adjacent| {
                if self.colors_match_at_corner(side, adjacent) {
                    Miter::Hard
                } else {
                    Miter::Soft
                }
            };
            let clips = self.clip_side_polygon(scene, side, miter(adjacent1), miter(adjacent2));
            let stroke_thickness = width
                .max(self.widths[adjacent1])
                .max(self.widths[adjacent2]);
            self.draw_side_from_path(
                scene,
                side,
                width as f32,
                stroke_thickness as f32,
                color,
                edge.line,
            );
            for _ in 0..clips {
                scene.pop_layer();
            }
            return;
        }
        let mut miter1 = self.compute_miter(side, adjacent1, completed);
        let mut miter2 = self.compute_miter(side, adjacent2, completed);
        let mut clips = 0;
        if edge.line.stroked() && (miter1 != Miter::None || miter2 != Miter::None) {
            clips = self.clip_side_polygon(scene, side, miter1, miter2);
            // 斜接已由裁剪施加，不再画进边的多边形。
            (miter1, miter2) = (Miter::None, Miter::None);
        }
        let adjacent_width = |miter: Miter, adjacent: usize| {
            if miter != Miter::None {
                self.widths[adjacent]
            } else {
                0
            }
        };
        self.draw_line_for_box_side(
            scene,
            side_rect,
            side,
            color,
            edge.line,
            [
                adjacent_width(miter1, adjacent1),
                adjacent_width(miter2, adjacent2),
            ],
            miter1 == Miter::Soft || miter2 == Miter::Soft,
        );
        for _ in 0..clips {
            scene.pop_layer();
        }
    }

    /// Blink `ClipBorderSidePolygon`：沿外角到内角的斜接线裁出这条边可能绘制的区域。
    /// 四边按顺时针取四边形（上：左→右，右：上→下，下：右→左，左：下→上），下、左边交换两端斜接。
    /// 内角有圆弧时，斜接线延长到内弧两端点连线。返回压入的裁剪层数。
    fn clip_side_polygon(
        &self,
        scene: &mut Scene,
        side: usize,
        miter1: Miter,
        miter2: Miter,
    ) -> usize {
        let (first, second) = if side == BOTTOM || side == LEFT {
            (miter2, miter1)
        } else {
            (miter1, miter2)
        };
        let [ol, ot, or, ob] = self.outer.map(|v| v as f32);
        let [il, it, ir, ib] = self.inner().map(|v| v as f32);
        let radii = self.inner_radii().map(|c| c.map(|v| v as f32));
        // 每个角：内角点、圆弧沿水平与垂直方向伸入框内的符号。
        let corner = |c: usize| -> ([f32; 2], [f32; 2]) {
            match c {
                0 => ([il, it], [1., 1.]),
                1 => ([ir, it], [-1., 1.]),
                2 => ([ir, ib], [-1., -1.]),
                _ => ([il, ib], [1., -1.]),
            }
        };
        // （外角起点，起点所在角，外角终点，终点所在角，沿边外延方向）
        let (e0, c0, e3, c3, extension) = match side {
            TOP => ([ol, ot], 0, [or, ot], 1, [-0.1, 0.]),
            RIGHT => ([or, ot], 1, [or, ob], 2, [0., -0.1]),
            BOTTOM => ([or, ob], 2, [ol, ob], 3, [0.1, 0.]),
            _ => ([ol, ob], 3, [ol, ot], 0, [0., 0.1]),
        };
        let inner_end = |outer: [f32; 2], c: usize| {
            let (point, sign) = corner(c);
            let [rx, ry] = radii[c];
            if rx == 0. && ry == 0. {
                return point;
            }
            let along_x = [point[0] + sign[0] * rx, point[1]];
            let along_y = [point[0], point[1] + sign[1] * ry];
            intersection(outer, point, along_x, along_y).unwrap_or(point)
        };
        let e1 = inner_end(e0, c0);
        let e2 = inner_end(e3, c3);
        let horizontal = side % 2 == 0;
        // 外接矩形的内沿取两端内点中更靠框内的一个。
        let depth_of = |p: [f32; 2]| if horizontal { p[1] } else { p[0] };
        let inward_larger = side == TOP || side == LEFT;
        let (d1, d2) = (depth_of(e1), depth_of(e2));
        let depth = if inward_larger {
            d1.max(d2)
        } else {
            d1.min(d2)
        };
        let at_depth = |p: [f32; 2]| {
            if horizontal {
                [p[0], depth]
            } else {
                [depth, p[1]]
            }
        };
        let (bound1, bound2) = (at_depth(e0), at_depth(e3));
        if first == second {
            self.push_quad(scene, [e0, e1, e2, e3], first == Miter::Soft);
            return 1;
        }
        // 两端抗锯齿不同时分两次裁剪：每次取外接矩形的三条边加一条斜接边，
        // 并沿斜接方向外延，保证两次裁剪在中间重叠。
        let add = |p: [f32; 2], d: [f32; 2]| [p[0] + d[0], p[1] + d[1]];
        let sub = |p: [f32; 2], d: [f32; 2]| [p[0] - d[0], p[1] - d[1]];
        let quad1 = [
            add(e0, extension),
            add(
                intersection(e0, e1, bound1, bound2).unwrap_or(bound1),
                extension,
            ),
            bound2,
            e3,
        ];
        self.push_quad(scene, quad1, first == Miter::Soft);
        let quad2 = [
            e0,
            bound1,
            sub(
                intersection(e2, e3, bound1, bound2).unwrap_or(bound2),
                extension,
            ),
            sub(e3, extension),
        ];
        self.push_quad(scene, quad2, second == Miter::Soft);
        2
    }

    /// Blink `ClipQuad`：非零绕数的四边形裁剪层。
    fn push_quad(&self, scene: &mut Scene, quad: [[f32; 2]; 4], antialias: bool) {
        let point = |p: [f32; 2]| [self.css(f64::from(p[0])), self.css(f64::from(p[1]))];
        let mut path = vec![PathVerb::Move { to: point(quad[0]) }];
        path.extend(quad[1..].iter().map(|&p| PathVerb::Line { to: point(p) }));
        path.push(PathVerb::Close);
        scene.commands.push(Command::PushPath {
            fill_rule: FillRule::Nonzero,
            path,
            antialias,
        });
    }

    /// Blink `DrawLineForBoxSide`：按线型画一条直边。`[x1, y1, x2, y2]` 为设备像素整数矩形，
    /// `adjacent` 为两端斜接所用的相邻边宽度（不斜接时为 0）。
    #[allow(clippy::too_many_arguments)]
    fn draw_line_for_box_side(
        &self,
        scene: &mut Scene,
        [x1, y1, x2, y2]: [i64; 4],
        side: usize,
        color: [u8; 4],
        line: BorderLine,
        adjacent: [i64; 2],
        antialias: bool,
    ) {
        let (thickness, length) = if side % 2 == 0 {
            (y2 - y1, x2 - x1)
        } else {
            (x2 - x1, y2 - y1)
        };
        if length <= 0 || thickness <= 0 {
            return;
        }
        let edge = self.edges[side];
        let rect = [x1, y1, x2, y2];
        match line.effective(thickness) {
            BorderLine::Dotted | BorderLine::Dashed => {
                scene.stroked_side(side, rect, line, color, self.scale);
            }
            BorderLine::Double => {
                self.draw_double_box_side(
                    scene, rect, length, side, color, thickness, adjacent, antialias,
                );
            }
            style @ (BorderLine::Groove | BorderLine::Ridge) => {
                self.draw_ridge_groove_box_side(
                    scene, rect, side, color, style, adjacent, antialias,
                );
            }
            style @ (BorderLine::Inset | BorderLine::Outset) => {
                let shaded = edge.shade(style, color);
                self.draw_solid_box_side(scene, rect, side, shaded, adjacent, antialias);
            }
            BorderLine::Solid => {
                self.draw_solid_box_side(scene, rect, side, color, adjacent, antialias);
            }
        }
    }

    /// Blink `DrawSolidBoxSide`：两端都不斜接时填矩形，否则填梯形（`FillPolygon`），
    /// 在帧里表示为多边形裁剪层中的矩形填充。
    fn draw_solid_box_side(
        &self,
        scene: &mut Scene,
        [x1, y1, x2, y2]: [i64; 4],
        side: usize,
        color: [u8; 4],
        [a1, a2]: [i64; 2],
        antialias: bool,
    ) {
        let rect = self.css_rect([x1, y1, x2, y2].map(|v| v as f64));
        if a1 == 0 && a2 == 0 {
            scene.box_item(rect, [[0.; 2]; 4], None, color);
            return;
        }
        let pos = |v: i64| v.max(0);
        let quad: [[i64; 2]; 4] = match side {
            TOP => [
                [x1 + pos(-a1), y1],
                [x1 + pos(a1), y2],
                [x2 - pos(a2), y2],
                [x2 - pos(-a2), y1],
            ],
            BOTTOM => [
                [x1 + pos(a1), y1],
                [x1 + pos(-a1), y2],
                [x2 - pos(-a2), y2],
                [x2 - pos(a2), y1],
            ],
            LEFT => [
                [x1, y1 + pos(-a1)],
                [x1, y2 - pos(-a2)],
                [x2, y2 - pos(a2)],
                [x2, y1 + pos(a1)],
            ],
            _ => [
                [x1, y1 + pos(a1)],
                [x1, y2 - pos(a2)],
                [x2, y2 - pos(-a2)],
                [x2, y1 + pos(-a1)],
            ],
        };
        self.push_quad(scene, quad.map(|p| p.map(|v| v as f32)), antialias);
        scene.box_item(rect, [[0.; 2]; 4], None, color);
        scene.pop_layer();
    }

    /// Blink `DrawDoubleBoxSide`：两条各宽 `(thickness + 1) / 3` 的实线，有斜接时按相邻边的
    /// 三分之一收进，递归画成实线边。
    #[allow(clippy::too_many_arguments)]
    fn draw_double_box_side(
        &self,
        scene: &mut Scene,
        [x1, y1, x2, y2]: [i64; 4],
        length: i64,
        side: usize,
        color: [u8; 4],
        thickness: i64,
        [a1, a2]: [i64; 2],
        antialias: bool,
    ) {
        let third = (thickness + 1) / 3;
        if a1 == 0 && a2 == 0 {
            let rects = if side % 2 == 0 {
                [
                    [x1, y1, x1 + length, y1 + third],
                    [x1, y2 - third, x1 + length, y2],
                ]
            } else {
                [
                    [x1, y1, x1 + third, y1 + length],
                    [x2 - third, y1, x2, y1 + length],
                ]
            };
            for rect in rects {
                self.draw_solid_box_side(scene, rect, side, color, [0, 0], antialias);
            }
            return;
        }
        let big_third = |a: i64| (if a > 0 { a + 1 } else { a - 1 }) / 3;
        let adjacent = [big_third(a1), big_third(a2)];
        // C++ 整数除法向零截断，与 Rust 的 i64 除法相同。
        let near = |a: i64| ((-a * 2 + 1) / 3).max(0);
        let far = |a: i64| ((a * 2 + 1) / 3).max(0);
        let lines = match side {
            TOP => [
                [x1 + near(a1), y1, x2 - near(a2), y1 + third],
                [x1 + far(a1), y2 - third, x2 - far(a2), y2],
            ],
            LEFT => [
                [x1, y1 + near(a1), x1 + third, y2 - near(a2)],
                [x2 - third, y1 + far(a1), x2, y2 - far(a2)],
            ],
            BOTTOM => [
                [x1 + far(a1), y1, x2 - far(a2), y1 + third],
                [x1 + near(a1), y2 - third, x2 - near(a2), y2],
            ],
            _ => [
                [x1, y1 + far(a1), x1 + third, y2 - far(a2)],
                [x2 - third, y1 + near(a1), x2, y2 - near(a2)],
            ],
        };
        for rect in lines {
            self.draw_line_for_box_side(
                scene,
                rect,
                side,
                color,
                BorderLine::Solid,
                adjacent,
                antialias,
            );
        }
    }

    /// Blink `DrawRidgeOrGrooveBoxSide`：边沿中线 `(y1 + y2 + 1) / 2` 分成两半。groove 外半为
    /// inset、内半为 outset，ridge 相反；上、左边的第一次调用是外半，下、右边的第一次调用是内半。
    #[allow(clippy::too_many_arguments)]
    fn draw_ridge_groove_box_side(
        &self,
        scene: &mut Scene,
        [x1, y1, x2, y2]: [i64; 4],
        side: usize,
        color: [u8; 4],
        style: BorderLine,
        [a1, a2]: [i64; 2],
        antialias: bool,
    ) {
        let (s1, s2) = if style == BorderLine::Groove {
            (BorderLine::Inset, BorderLine::Outset)
        } else {
            (BorderLine::Outset, BorderLine::Inset)
        };
        let big_half = |a: i64| (if a > 0 { a + 1 } else { a - 1 }) / 2;
        let first_adjacent = [big_half(a1), big_half(a2)];
        let second_adjacent = [a1 / 2, a2 / 2];
        let mid_y = (y1 + y2 + 1) / 2;
        let mid_x = (x1 + x2 + 1) / 2;
        let calls = match side {
            TOP => [
                (
                    [x1 + (-a1).max(0) / 2, y1, x2 - (-a2).max(0) / 2, mid_y],
                    s1,
                ),
                (
                    [
                        x1 + (a1 + 1).max(0) / 2,
                        mid_y,
                        x2 - (a2 + 1).max(0) / 2,
                        y2,
                    ],
                    s2,
                ),
            ],
            LEFT => [
                (
                    [x1, y1 + (-a1).max(0) / 2, mid_x, y2 - (-a2).max(0) / 2],
                    s1,
                ),
                (
                    [
                        mid_x,
                        y1 + (a1 + 1).max(0) / 2,
                        x2,
                        y2 - (a2 + 1).max(0) / 2,
                    ],
                    s2,
                ),
            ],
            BOTTOM => [
                ([x1 + a1.max(0) / 2, y1, x2 - a2.max(0) / 2, mid_y], s2),
                (
                    [
                        x1 + (-a1 + 1).max(0) / 2,
                        mid_y,
                        x2 - (-a2 + 1).max(0) / 2,
                        y2,
                    ],
                    s1,
                ),
            ],
            _ => [
                ([x1, y1 + a1.max(0) / 2, mid_x, y2 - a2.max(0) / 2], s2),
                (
                    [
                        mid_x,
                        y1 + (-a1 + 1).max(0) / 2,
                        x2,
                        y2 - (-a2 + 1).max(0) / 2,
                    ],
                    s1,
                ),
            ],
        };
        let [(first, first_style), (second, second_style)] = calls;
        self.draw_line_for_box_side(
            scene,
            first,
            side,
            color,
            first_style,
            first_adjacent,
            antialias,
        );
        self.draw_line_for_box_side(
            scene,
            second,
            side,
            color,
            second_style,
            second_adjacent,
            antialias,
        );
    }

    /// Blink `DrawBoxSideFromPath`：在边多边形裁剪与圆角环裁剪内画一条圆角边。
    fn draw_side_from_path(
        &self,
        scene: &mut Scene,
        side: usize,
        thickness: f32,
        stroke_thickness: f32,
        color: [u8; 4],
        line: BorderLine,
    ) {
        if thickness <= 0. {
            return;
        }
        let line = if line == BorderLine::Double && thickness < 3. {
            BorderLine::Solid
        } else {
            line
        };
        match line {
            BorderLine::Dotted | BorderLine::Dashed => {
                self.draw_dashed_dotted_from_path(scene, thickness, stroke_thickness, color, line);
            }
            BorderLine::Double => {
                self.draw_double_from_path(scene, side, thickness, stroke_thickness, color);
            }
            BorderLine::Groove | BorderLine::Ridge => {
                self.draw_ridge_groove_from_path(
                    scene,
                    side,
                    thickness,
                    stroke_thickness,
                    color,
                    line,
                );
            }
            BorderLine::Inset | BorderLine::Outset | BorderLine::Solid => {
                // 填满外框，由外层的边多边形与圆角环裁剪出这条边。
                let color = self.edges[side].shade(line, color);
                let outer = self.css_rect(self.outer.map(|v| v as f64));
                scene.box_item(outer, [[0.; 2]; 4], None, color);
            }
        }
    }

    /// Blink `DrawDashedDottedBoxSideFromPath`：沿取整后的中线圆角矩形描边。路径长度按
    /// Skia `SkPathMeasure` 计算，闭合路径的段长与间隔由 `DashEffectFromStrokeStyle` 决定。
    /// 粗点线（宽度大于 3）按边宽、圆头描点（`DrawWideDottedBoxSideFromPath`）；其余按相邻三边
    /// 最大宽度的 2.2 倍、平头描边，宽出的部分由边多边形与圆角环裁掉。
    fn draw_dashed_dotted_from_path(
        &self,
        scene: &mut Scene,
        thickness: f32,
        stroke_thickness: f32,
        color: [u8; 4],
        line: BorderLine,
    ) {
        // Blink `CenterOutsets`：各边向内收半个边宽。
        let (rect, radii) = self.inset_round_rect(self.widths.map(|w| w as f64 * 0.5));
        if rect[2] <= rect[0] || rect[3] <= rect[1] {
            return;
        }
        let length = round_rect_length(rect.map(|v| v as f32), radii.map(|c| c.map(|v| v as f32)));
        let (width, dash, round_cap) = if stroke_is_dashed(thickness, line) {
            const THICKNESS_MULTIPLIER: f32 = 2. * 1.1;
            let dash = dash_effect(line, thickness, length, true);
            (stroke_thickness * THICKNESS_MULTIPLIER, dash, false)
        } else {
            let dash = dash_effect(BorderLine::Dotted, thickness, length, true);
            (thickness, dash, true)
        };
        let scale = |v: f32| self.css(f64::from(v));
        scene.commands.push(Command::Stroke {
            rect: self.css_rect(rect),
            radii: self.css_radii(radii),
            width: scale(width),
            color,
            dash: dash.map(|d| [scale(d.on), scale(d.off)]),
            round_cap,
            source: None,
        });
    }

    /// Blink `DrawDoubleBoxSideFromPath`：内条裁到按 `round(2w/3)` 内缩的圆角矩形之内，外条
    /// 裁到按 `round(w/3)` 内缩的圆角矩形之外，各自按实线画。四边各用自己的条带宽度。
    fn draw_double_from_path(
        &self,
        scene: &mut Scene,
        side: usize,
        thickness: f32,
        stroke_thickness: f32,
        color: [u8; 4],
    ) {
        let stripe = |numerator: f32| {
            self.widths
                .map(|w| f64::from((w as f32 * numerator / 3.).round()))
        };
        scene.commands.push(Command::Push {
            opacity: 1.,
            clip: Some(self.clip(self.inset_round_rect(stripe(2.)))),
            fold: false,
            transformed: false,
        });
        self.draw_side_from_path(
            scene,
            side,
            thickness,
            stroke_thickness,
            color,
            BorderLine::Solid,
        );
        scene.pop_layer();
        scene.commands.push(Command::PushOutside {
            clip: self.clip(self.inset_round_rect(stripe(1.))),
        });
        self.draw_side_from_path(
            scene,
            side,
            thickness,
            stroke_thickness,
            color,
            BorderLine::Solid,
        );
        scene.pop_layer();
    }

    /// Blink `DrawRidgeGrooveBoxSideFromPath`：先按外半的明暗画满整条边，再裁到中线圆角矩形
    /// 之内按内半的明暗覆盖。
    fn draw_ridge_groove_from_path(
        &self,
        scene: &mut Scene,
        side: usize,
        thickness: f32,
        stroke_thickness: f32,
        color: [u8; 4],
        line: BorderLine,
    ) {
        let (s1, s2) = if line == BorderLine::Groove {
            (BorderLine::Inset, BorderLine::Outset)
        } else {
            (BorderLine::Outset, BorderLine::Inset)
        };
        self.draw_side_from_path(scene, side, thickness, stroke_thickness, color, s1);
        let center = self.inset_round_rect(self.widths.map(|w| w as f64 * 0.5));
        scene.commands.push(Command::Push {
            opacity: 1.,
            clip: Some(self.clip(center)),
            fold: false,
            transformed: false,
        });
        self.draw_side_from_path(scene, side, thickness, stroke_thickness, color, s2);
        scene.pop_layer();
    }
}

/// Blink `BorderStyleHasUnmatchedColorsAtCorner`：立体线型在右上角与左下角两侧明暗不同。
/// 按局部的上 / 左边判断，镜像变换后仍落在明暗交界的角上。
fn unmatched_colors_at_corner(edge: BorderEdge, other: BorderEdge) -> bool {
    edge.line.three_d() && edge.top_left != other.top_left
}

/// Blink `BorderStylesRequireMiter`。
fn styles_require_miter(edge: BorderEdge, other: BorderEdge) -> bool {
    let (style, adjacent) = (edge.line, other.line);
    if style == BorderLine::Double
        || adjacent == BorderLine::Double
        || adjacent == BorderLine::Groove
        || adjacent == BorderLine::Ridge
    {
        return true;
    }
    if style.stroked() != adjacent.stroked() {
        return true;
    }
    if style != adjacent {
        return true;
    }
    unmatched_colors_at_corner(edge, other)
}

#[cfg(test)]
mod tests {
    use super::super::RasterMode;
    use super::*;

    fn edge(line: BorderLine, color: [u8; 4], side: usize) -> BorderEdge {
        BorderEdge {
            color,
            line,
            top_left: side == TOP || side == LEFT,
        }
    }

    fn paint(lines: [BorderLine; 4], colors: [[u8; 4]; 4], radius: f64) -> Vec<Command> {
        let mut scene = Scene::new(1., RasterMode::Portable);
        scene.border_item(
            Rect {
                x: 0.,
                y: 0.,
                width: 60.,
                height: 40.,
            },
            [[radius; 2]; 4],
            [6.; 4],
            std::array::from_fn(|i| edge(lines[i], colors[i], i)),
            false,
        );
        scene.commands
    }

    #[test]
    fn inner_renderable_uses_the_shared_blink_check() {
        // 与 `paint_hints::inner_is_renderable` 同一份判断：相邻半径之和 20.001 落在
        // `IsRenderable` 的 1.0001 容差之内。
        let border = ComplexBorder {
            outer: [0, 0, 20, 20],
            widths: [0; 4],
            edges: [edge(BorderLine::Dashed, [0, 0, 0, 255], TOP); 4],
            visible: [false; 4],
            radii: [[10.001, 5.], [10., 5.], [0.; 2], [0.; 2]],
            scale: 1.,
        };
        assert!(border.inner_renderable());
        let border = ComplexBorder {
            radii: [[10.01, 5.], [10., 5.], [0.; 2], [0.; 2]],
            ..border
        };
        assert!(!border.inner_renderable());
    }

    fn balanced(commands: &[Command]) -> bool {
        let mut depth = 0_i32;
        for command in commands {
            match command {
                Command::Push { .. } | Command::PushPath { .. } | Command::PushOutside { .. } => {
                    depth += 1
                }
                Command::Pop => depth -= 1,
                _ => {}
            }
            if depth < 0 {
                return false;
            }
        }
        depth == 0
    }

    #[test]
    fn mixed_dashed_and_solid_clips_dashes_with_soft_miters() {
        let black = [0, 0, 0, 255];
        let commands = paint(
            [
                BorderLine::Dashed,
                BorderLine::Solid,
                BorderLine::Dashed,
                BorderLine::Solid,
            ],
            [black; 4],
            0.,
        );
        assert!(balanced(&commands));
        // 实线边后画、会覆盖角，所以虚线边不斜接；实线边与虚线相邻要硬斜接（梯形不抗锯齿）。
        let hard = commands.iter().any(|c| {
            matches!(
                c,
                Command::PushPath {
                    antialias: false,
                    ..
                }
            )
        });
        assert!(hard);
    }

    #[test]
    fn groove_splits_each_side_into_dark_and_light_halves() {
        let base = [200, 120, 40, 255];
        let commands = paint([BorderLine::Groove; 4], [base; 4], 0.);
        assert!(balanced(&commands));
        let dark = crate::style::border_shade(base, true);
        let light = crate::style::border_shade(base, false);
        let colors: Vec<[u8; 4]> = commands
            .iter()
            .filter_map(|c| match c {
                Command::Box { color, .. } => Some(*color),
                _ => None,
            })
            .collect();
        assert!(colors.contains(&dark) && colors.contains(&light));
        assert!(colors.iter().all(|c| *c == dark || *c == light));
    }

    #[test]
    fn rounded_dashed_border_strokes_the_center_line() {
        let commands = paint([BorderLine::Dashed; 4], [[30, 60, 90, 255]; 4], 12.);
        assert!(balanced(&commands));
        let stroke = commands.iter().find_map(|c| match c {
            Command::Stroke {
                rect,
                width,
                dash,
                round_cap,
                ..
            } => Some((*rect, *width, *dash, *round_cap)),
            _ => None,
        });
        let (rect, width, dash, round_cap) = stroke.expect("圆角虚线应沿中线描边");
        assert_eq!(
            (rect.x, rect.y, rect.width, rect.height),
            (3., 3., 54., 34.)
        );
        assert!((width - 6. * 2.2).abs() < 1e-4);
        assert!(dash.is_some() && !round_cap);
    }

    #[test]
    fn translucent_adjacent_group_gets_its_own_layer() {
        // 上、右边半透明且相邻，组内会重叠，开透明图层；不透明组不开图层，最内层的半透明组先画。
        let commands = paint(
            [BorderLine::Dotted; 4],
            [
                [0, 0, 0, 128],
                [0, 0, 0, 128],
                [0, 0, 0, 255],
                [0, 0, 0, 255],
            ],
            0.,
        );
        assert!(balanced(&commands));
        assert!(matches!(
            commands.first(),
            Some(Command::Push { clip: None, .. })
        ));
    }
}
