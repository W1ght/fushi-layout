//! 合并边框由表格统一绘制。共享边只绘制一次，交点归属取决于实际边宽及单元格来源。
//! 规则对照 Blink TablePainter::PaintCollapsedBorders 与 ComputeEdgeJoints。
use super::{LayoutContext, NodeId, Rect, Scene};
use crate::style::TableRole;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
struct Edge {
    width: f64,
    order: usize,
    color: [u8; 4],
}

impl Edge {
    fn wins(self, other: Self) -> bool {
        self.width > other.width || (self.width == other.width && self.order <= other.order)
    }
}

// 小数坐标先映射到 LayoutUnit，等整张网格的交点确定以后才对齐 CSS 像素。
fn unit(x: f64) -> i64 {
    (x * 64.).round() as i64
}
fn css(x: i64) -> f64 {
    x as f64 / 64.
}

#[derive(Default)]
struct Edges {
    // (纵坐标、横坐标、是否横边)，同一交点先画纵边。
    lines: BTreeMap<(usize, usize, bool), Edge>,
}

impl Edges {
    fn add(&mut self, at: (usize, usize, bool), edge: Edge) {
        if edge.width <= 0. {
            return;
        }
        self.lines
            .entry(at)
            .and_modify(|old| {
                if edge.wins(*old) {
                    *old = edge
                }
            })
            .or_insert(edge);
    }

    // 边在交点获胜时占据相交边宽的一半，失败则让出这半宽。
    fn extend(&self, y: usize, x: usize, horizontal: bool, edge: Edge) -> f64 {
        let mut own = true;
        let mut cross = 0f64;
        for (row, col, axis) in [
            (y, x, true),
            (y, x, false),
            (y, x.wrapping_sub(1), true),
            (y.wrapping_sub(1), x, false),
        ] {
            if let Some(&neighbor) = self.lines.get(&(row, col, axis)) {
                if axis != horizontal {
                    cross = cross.max(neighbor.width);
                }
                own &= edge.wins(neighbor);
            }
        }
        if own {
            cross * 0.5
        } else {
            -cross * 0.5
        }
    }

    fn paint(
        &self,
        xs: &[i64],
        ys: &[i64],
        group_ends: &std::collections::BTreeSet<i64>,
        scene: &mut Scene,
    ) {
        // 一行的横边、纵边按网格顺序交替，行组的末条横边随该组结束，
        // 不能挪到下一行组的纵边之后，否则非整数 DPR 下交点透明度会变化。
        let mut edges = self.lines.iter().collect::<Vec<_>>();
        edges.sort_by_key(|&(&(y, x, h), _)| (y, group_ends.contains(&ys[y]) && !h, x, h));
        for (&(y, x, h), &e) in edges {
            let (u, v) = (css(xs[x]), css(ys[y]));
            let half = e.width * 0.5;
            let start = self.extend(y, x, h, e);
            let rect = if h {
                let end = self.extend(y, x + 1, h, e);
                Rect {
                    x: u - start,
                    y: v - half,
                    width: css(xs[x + 1]) - u + start + end,
                    height: e.width,
                }
            } else {
                let end = self.extend(y + 1, x, h, e);
                Rect {
                    x: u - half,
                    y: v - start,
                    width: e.width,
                    height: css(ys[y + 1]) - v + start + end,
                }
            };
            if rect.width > 0. && rect.height > 0. && e.color[3] > 0 {
                scene.background_item(rect, [[0.; 2]; 4], e.color, false);
            }
        }
    }
}

impl LayoutContext<'_> {
    pub(super) fn cell_uses_table_grid(&self, id: NodeId) -> bool {
        if self.style(id).table.role != TableRole::Cell {
            return false;
        }
        let Some(row) = self.dom.node(id).parent else {
            return false;
        };
        if self
            .styles
            .get(&row)
            .is_none_or(|s| s.table.role != TableRole::Row)
        {
            return false;
        }
        let Some(mut parent) = self.dom.node(row).parent else {
            return false;
        };
        if self.styles.get(&parent).is_some_and(|s| {
            matches!(
                s.table.role,
                TableRole::Header | TableRole::Group | TableRole::Footer
            )
        }) {
            let Some(table) = self.dom.node(parent).parent else {
                return false;
            };
            parent = table;
        }
        self.styles
            .get(&parent)
            .is_some_and(|s| s.table.role == TableRole::Table && s.table.collapse)
    }

    /// 行组和行的背景分别在每个单元格的区域内裁出，间距不会着色。
    pub(super) fn paint_table_background(&self, id: NodeId, scene: &mut Scene, transformed: bool) {
        let style = self.style(id);
        let paint_row = |row: NodeId, scene: &mut Scene| {
            for (cell, role) in self.table_children(row) {
                if role == TableRole::Cell {
                    if let Some(&rect) = self.box_rects.get(&cell) {
                        scene.background_item(
                            rect,
                            [[0.; 2]; 4],
                            style.background_color,
                            transformed,
                        );
                    }
                }
            }
        };
        if style.table.role == TableRole::Row {
            paint_row(id, scene);
        } else {
            for (row, role) in self.table_children(id) {
                if role == TableRole::Row {
                    paint_row(row, scene);
                }
            }
        }
    }

    pub(super) fn paint_table_grid(&self, table: NodeId, scene: &mut Scene) {
        let mut rows = vec![];
        let mut group_ends = std::collections::BTreeSet::new();
        for (child, role) in self.table_children(table) {
            match role {
                TableRole::Row => rows.push(child),
                TableRole::Header | TableRole::Group | TableRole::Footer => {
                    if let Some(rect) = self.box_rects.get(&child) {
                        group_ends.insert(unit(rect.y + rect.height));
                    }
                    rows.extend(
                        self.table_children(child)
                            .into_iter()
                            .filter_map(|(row, r)| (r == TableRole::Row).then_some(row)),
                    );
                }
                _ => {}
            }
        }
        let mut cells = vec![];
        let mut xs = vec![];
        let mut ys = vec![];
        for row in rows {
            for (id, role) in self.table_children(row) {
                if role != TableRole::Cell {
                    continue;
                }
                let Some(r) = self.box_rects.get(&id) else {
                    continue;
                };
                if r.width <= 0. || r.height <= 0. {
                    continue;
                }
                let (l, rgt, t, b) = (
                    unit(r.x),
                    unit(r.x + r.width),
                    unit(r.y),
                    unit(r.y + r.height),
                );
                xs.extend([l, rgt]);
                ys.extend([t, b]);
                cells.push((id, l, rgt, t, b));
            }
        }
        xs.sort_unstable();
        xs.dedup();
        ys.sort_unstable();
        ys.dedup();
        let mut grid = Edges::default();
        for (order, (id, l, r, t, b)) in cells.into_iter().enumerate() {
            let s = self.style(id);
            let colors = s.border_flat_colors();
            let edge = |i: usize| Edge {
                width: s.border_width[i],
                order,
                color: colors[i],
            };
            let ix = |pos| xs.binary_search(&pos).expect("已登记列边界");
            let iy = |pos| ys.binary_search(&pos).expect("已登记行边界");
            let (l, r, t, b) = (ix(l), ix(r), iy(t), iy(b));
            for x in l..r {
                grid.add((t, x, true), edge(0));
                grid.add((b, x, true), edge(2));
            }
            for y in t..b {
                grid.add((y, l, false), edge(3));
                grid.add((y, r, false), edge(1));
            }
        }
        grid.paint(&xs, &ys, &group_ends, scene);
    }
}
