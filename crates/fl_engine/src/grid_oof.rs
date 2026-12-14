//! 绝对定位的网格子元素以网格区域为包含块（CSS Grid 1 §9.2；Blink
//! `GridLayoutAlgorithm::ComputeOutOfFlowItemContainingRect` 与 `PlaceOutOfFlowItems`）：
//! - 放置属性按流内规则解析；样式为 `auto` 的一侧与落在隐式网格之外的线改取网格容器的
//!   内边距边（见 [`super::place::resolve_out_of_flow`]）。脱流子元素不参与自动放置，
//!   也不产生隐式轨道；
//! - 起线取其后轨道的起点；止线落在网格内部时取其前一轨道的终点，即不含间距与内容分布
//!   插入的空间（Blink 从止线偏移里减去 gutter）；
//! - 只有网格容器本身是包含块时才生效（`place_absolute` 比对包含块节点）；
//! - 两侧偏移都是 `auto` 时，静态位置按 `justify-self / align-self` 在该区域内对齐
//!   （CSS Box Alignment 3 §5.? 绝对定位盒的对齐；`normal / stretch` 按 start）。
//!
//! 区域以「到内边距盒某条物理边的距离」记录：网格排版时容器最终的块尺寸（min / max
//! 约束、竖排 rl 的右对齐平移）还没定，脱流定位在所有祖先排完之后再换算成绝对坐标。
use super::super::{Display, Rect};
use super::place::{self, AxisLines};
use super::{floor_layout_unit, ComputedStyle, LayoutContext, NodeId};
use crate::style::grid_style::Line;
use crate::style::AlignItems;

/// 区域的一条物理边：到网格容器内边距盒左 / 上边（`Near`）或右 / 下边（`Far`）的距离。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) enum Edge {
    Near(f64),
    Far(f64),
}

/// 静态位置在区域内的物理对齐。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum StaticAlign {
    Near,
    Center,
    Far,
}

/// 一个脱流网格子元素的包含块（网格区域）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct GridOofArea {
    /// 记录该区域的网格容器；只有它就是包含块时才使用本区域。
    pub(in super::super) grid: NodeId,
    /// 左、右、上、下四条边；`None` 表示网格容器内边距盒的对应边。
    edges: [Option<Edge>; 4],
    /// 静态位置的物理对齐（水平、竖直）。
    align: [StaticAlign; 2],
}

impl GridOofArea {
    /// 以网格容器当前的内边距盒换算出区域的绝对矩形。
    pub(in super::super) fn containing_rect(&self, pad: Rect) -> Rect {
        let pos = |e: Option<Edge>, near: f64, size: f64, default: f64| -> f64 {
            match e {
                None => default,
                Some(Edge::Near(d)) => near + d,
                Some(Edge::Far(d)) => near + size - d,
            }
        };
        let l = pos(self.edges[0], pad.x, pad.width, pad.x);
        let r = pos(self.edges[1], pad.x, pad.width, pad.x + pad.width);
        let t = pos(self.edges[2], pad.y, pad.height, pad.y);
        let b = pos(self.edges[3], pad.y, pad.height, pad.y + pad.height);
        Rect {
            x: l,
            y: t,
            width: (r - l).max(0.),
            height: (b - t).max(0.),
        }
    }

    /// 两侧偏移都是 `auto` 时的静态位置（边框盒左上角）。`size` 为边框盒宽高，
    /// `margin` 为上、右、下、左外边距。
    pub(in super::super) fn static_position(
        &self,
        cb: Rect,
        size: (f64, f64),
        margin: [f64; 4],
    ) -> (f64, f64) {
        let put = |a: StaticAlign, origin: f64, avail: f64, size: f64, m0: f64, m1: f64| -> f64 {
            match a {
                StaticAlign::Near => origin + m0,
                StaticAlign::Center => {
                    origin + m0 + floor_layout_unit((avail - size - m0 - m1) / 2.)
                }
                StaticAlign::Far => origin + avail - size - m1,
            }
        };
        (
            put(self.align[0], cb.x, cb.width, size.0, margin[3], margin[1]),
            put(self.align[1], cb.y, cb.height, size.1, margin[0], margin[2]),
        )
    }
}

/// 网格一轴排好后的几何。
pub(super) struct OofAxis<'a> {
    /// 各轨道起止位置（相对内容盒逻辑起点，已含内容分布对齐）。
    pub starts: &'a [f64],
    pub ends: &'a [f64],
    /// 显式网格各条线的名字（下标为显式线号）。
    pub names: &'a [Vec<String>],
    /// 显式网格之前的隐式轨道数。
    pub offset: usize,
    /// 该轴沿物理水平。
    pub horizontal: bool,
    /// 该轴的逻辑起点在物理右 / 下边。
    pub reversed: bool,
    /// 逻辑起点一侧的内边距（内边距边到内容边的距离）。
    pub pad_start: f64,
}

/// 第 `line` 条线相对内容盒逻辑起点的位置。起线取其后轨道的起点（末线取末轨道终点）；
/// 止线取其前轨道的终点（首线取首轨道起点）。
fn line_offset(starts: &[f64], ends: &[f64], line: usize, is_end: bool) -> f64 {
    let n = starts.len();
    if n == 0 {
        return 0.;
    }
    if is_end {
        if line == 0 {
            starts[0]
        } else {
            ends[(line - 1).min(n - 1)]
        }
    } else if line < n {
        starts[line]
    } else {
        ends[n - 1]
    }
}

impl OofAxis<'_> {
    /// 该轴上（物理较小一侧的边，物理较大一侧的边）。
    fn edges(&self, start: &Line, end: &Line) -> (Option<Edge>, Option<Edge>) {
        let axis = AxisLines {
            count: self.names.len().saturating_sub(1),
            names: self.names,
        };
        let (s, e) = place::resolve_out_of_flow(&axis, start, end, self.offset, self.starts.len());
        let s = s.map(|l| self.pad_start + line_offset(self.starts, self.ends, l, false));
        let e = e.map(|l| self.pad_start + line_offset(self.starts, self.ends, l, true));
        if self.reversed {
            (e.map(Edge::Far), s.map(Edge::Far))
        } else {
            (s.map(Edge::Near), e.map(Edge::Near))
        }
    }

    /// 自身对齐换成物理方向：`left / right` 只在物理水平轴上有意义，其余按 start。
    fn align(&self, a: AlignItems) -> StaticAlign {
        let logical_end = match a {
            AlignItems::Center => return StaticAlign::Center,
            AlignItems::Left if self.horizontal => return StaticAlign::Near,
            AlignItems::Right if self.horizontal => return StaticAlign::Far,
            AlignItems::End | AlignItems::FlexEnd | AlignItems::LastBaseline => true,
            _ => false,
        };
        if logical_end != self.reversed {
            StaticAlign::Far
        } else {
            StaticAlign::Near
        }
    }
}

impl LayoutContext<'_> {
    /// 网格容器的脱流子元素（含 `display: contents` 子元素之下的），按树序。
    fn grid_out_of_flow_children(&self, id: NodeId, out: &mut Vec<NodeId>) {
        for &c in &self.dom.node(id).children {
            if self.dom.tag_name(c).is_none() || self.style(c).display == Display::None {
                continue;
            }
            if self.is_out_of_flow(c) {
                out.push(c);
            } else if self.style(c).display == Display::Contents {
                self.grid_out_of_flow_children(c, out);
            }
        }
    }

    /// 记录网格容器各脱流子元素的网格区域，供 `place_absolute` 用作包含块。
    pub(super) fn grid_record_out_of_flow(
        &mut self,
        id: NodeId,
        style: &ComputedStyle,
        columns: &OofAxis,
        rows: &OofAxis,
    ) {
        let mut kids = Vec::new();
        self.grid_out_of_flow_children(id, &mut kids);
        for c in kids {
            let cs = self.style(c);
            let p = &cs.grid.placement;
            let col = columns.edges(&p.column_start, &p.column_end);
            let row = rows.edges(&p.row_start, &p.row_end);
            let or_items = |own: AlignItems, items: AlignItems| match own {
                AlignItems::Auto => items,
                other => other,
            };
            let col_align = columns.align(or_items(cs.grid.justify_self, style.grid.justify_items));
            let row_align = rows.align(or_items(cs.align_self, style.align_items));
            let mut edges = [None; 4];
            let mut align = [StaticAlign::Near; 2];
            for (horizontal, (lo, hi), a) in [
                (columns.horizontal, col, col_align),
                (rows.horizontal, row, row_align),
            ] {
                let (i, j) = if horizontal { (0, 0) } else { (2, 1) };
                edges[i] = lo;
                edges[i + 1] = hi;
                align[j] = a;
            }
            self.grid_oof_areas.insert(
                c,
                GridOofArea {
                    grid: id,
                    edges,
                    align,
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interior_end_line_excludes_the_gap() {
        // 两条 50px 轨道、10px 间距：第 2 条线作止线取 50，作起线取 60。
        let starts = [0., 60.];
        let ends = [50., 110.];
        assert_eq!(line_offset(&starts, &ends, 1, true), 50.);
        assert_eq!(line_offset(&starts, &ends, 1, false), 60.);
        assert_eq!(line_offset(&starts, &ends, 2, false), 110.);
        assert_eq!(line_offset(&starts, &ends, 0, true), 0.);
    }

    #[test]
    fn far_edges_follow_the_padding_box() {
        let a = GridOofArea {
            grid: NodeId::default(),
            edges: [
                Some(Edge::Far(30.)),
                Some(Edge::Far(10.)),
                None,
                Some(Edge::Near(20.)),
            ],
            align: [StaticAlign::Far, StaticAlign::Center],
        };
        let pad = Rect {
            x: 100.,
            y: 50.,
            width: 200.,
            height: 80.,
        };
        let r = a.containing_rect(pad);
        assert_eq!((r.x, r.y, r.width, r.height), (270., 50., 20., 20.));
        // 宽 10、高 6 的盒：水平贴区域右边，竖直居中（(20 - 6) / 2 = 7）。
        assert_eq!(a.static_position(r, (10., 6.), [0.; 4]), (280., 57.));
    }
}
