//! 表格绘制：合并边框网格、列与列组背景、行与行组背景、`empty-cells`。
//!
//! 合并边框由表格统一绘制（Blink `TablePainter::PaintCollapsedBorders`）：冲突已在
//! table_borders.rs 解决，这里把逻辑网格线映射到物理坐标，共享边只绘制一次，交点
//! 归属取决于实际边宽及登记顺序（`ComputeEdgeJoints`）。单元格、行、行组、列与表格
//! 自身在合并模型下都不再各自绘制边框。
use super::table_borders::Collapsed;
use super::table_grid::TableGrid;
use super::table_layout::has_content;
use super::{LayoutContext, NodeId, Rect, Scene};
use crate::style::{Direction, TableRole, WritingMode};
use std::collections::{BTreeMap, BTreeSet};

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

    fn paint(&self, xs: &[i64], ys: &[i64], group_ends: &BTreeSet<i64>, scene: &mut Scene) {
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

/// 某段网格线的物理位置：逻辑线号经书写模式映射后的物理线号。
struct Mapping {
    vertical: bool,
    /// 行内方向的物理坐标递减（横排 rtl、竖排 rtl）。
    inline_reversed: bool,
    /// 块轴物理坐标递减（vertical-rl）。
    block_reversed: bool,
    columns: usize,
    rows: usize,
}

impl Mapping {
    fn inline_index(&self, c: usize) -> usize {
        if self.inline_reversed {
            self.columns - c
        } else {
            c
        }
    }

    fn block_index(&self, r: usize) -> usize {
        if self.block_reversed {
            self.rows - r
        } else {
            r
        }
    }

    /// 块轴线 r 上第 c 段（跨第 c 列）的物理键。
    fn block_segment(&self, r: usize, c: usize) -> (usize, usize, bool) {
        let seg = self.inline_index(c).min(self.inline_index(c + 1));
        let line = self.block_index(r);
        if self.vertical {
            (seg, line, false)
        } else {
            (line, seg, true)
        }
    }

    /// 行内轴线 c 上第 r 段（跨第 r 行）的物理键。
    fn inline_segment(&self, c: usize, r: usize) -> (usize, usize, bool) {
        let seg = self.block_index(r).min(self.block_index(r + 1));
        let line = self.inline_index(c);
        if self.vertical {
            (line, seg, true)
        } else {
            (seg, line, false)
        }
    }
}

impl LayoutContext<'_> {
    /// 元素所在的表格：单元格、行、行组、列、列组沿父链向上最多三层。
    fn owning_table(&self, id: NodeId) -> Option<NodeId> {
        let mut current = id;
        for _ in 0..4 {
            let style = self.styles.get(&current)?;
            match style.table.role {
                TableRole::Table => return Some(current),
                TableRole::Other | TableRole::Caption => return None,
                _ => current = self.dom.node(current).parent?,
            }
        }
        None
    }

    /// 合并边框模型下，表格自身与其内部盒的边框都由表格网格统一绘制。
    pub(super) fn cell_uses_table_grid(&self, id: NodeId) -> bool {
        let Some(style) = self.styles.get(&id) else {
            return false;
        };
        if matches!(style.table.role, TableRole::Other | TableRole::Caption) {
            return false;
        }
        self.owning_table(id)
            .and_then(|t| self.styles.get(&t))
            .is_some_and(|s| s.table.collapse)
    }

    /// `empty-cells: hide`（仅分离边框模型）：空单元格不绘制背景与边框。
    pub(super) fn hides_empty_cell(&self, id: NodeId) -> bool {
        let Some(style) = self.styles.get(&id) else {
            return false;
        };
        style.table.role == TableRole::Cell
            && style.table.hide_empty
            && !style.table.collapse
            && !has_content(self, id)
    }

    /// 行组和行的背景分别在每个单元格的区域内裁出，间距不会着色。
    pub(super) fn paint_table_background(&self, id: NodeId, scene: &mut Scene, transformed: bool) {
        let style = self.style(id);
        let paint_row = |row: NodeId, scene: &mut Scene| {
            for (cell, role) in self.table_children(row) {
                if role == TableRole::Cell && !self.hides_empty_cell(cell) {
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

    /// 每列在行内方向的物理区间（较小坐标、较大坐标），由起止于该列的单元格求得，
    /// 只被跨越的列沿用相邻列的边界。
    fn column_ranges(&self, grid: &TableGrid, vertical: bool, rtl: bool) -> Vec<(f64, f64)> {
        let n = grid.column_count();
        let mut starts = vec![None; n];
        let mut ends = vec![None; n];
        for cell in &grid.cells {
            let Some(r) = self.box_rects.get(&cell.id) else {
                continue;
            };
            let (lo, hi) = if vertical {
                (r.y, r.y + r.height)
            } else {
                (r.x, r.x + r.width)
            };
            let (start, end) = if rtl { (hi, lo) } else { (lo, hi) };
            starts[cell.column].get_or_insert(start);
            ends[cell.column + cell.span - 1].get_or_insert(end);
        }
        let mut previous_end: Option<f64> = None;
        (0..n)
            .map(|c| {
                let start = starts[c].or(previous_end).unwrap_or(0.);
                let end = ends[c].unwrap_or(start);
                previous_end = Some(end);
                (start.min(end), start.max(end))
            })
            .collect()
    }

    /// 列组与列的背景（CSS 2.2 §17.5.1 的第 2、3 层）：在各单元格区域内按列裁出，
    /// 先画列组再画列，同一来源的相邻列合并成一个矩形。
    pub(super) fn paint_table_columns(&self, table: NodeId, scene: &mut Scene, transformed: bool) {
        let style = self.style(table);
        if style.table.role != TableRole::Table {
            return;
        }
        let grid = self.table_grid(table);
        if grid
            .columns
            .iter()
            .all(|c| c.col.is_none() && c.group.is_none())
        {
            return;
        }
        let vertical = style.writing_mode.is_vertical();
        let ranges = self.column_ranges(&grid, vertical, style.direction == Direction::Rtl);
        for cell in &grid.cells {
            if self.hides_empty_cell(cell.id) {
                continue;
            }
            let Some(&rect) = self.box_rects.get(&cell.id) else {
                continue;
            };
            let span = cell.column..cell.column + cell.span;
            for layer in 0..2 {
                let source = |c: usize| {
                    let column = grid.columns[c];
                    if layer == 0 {
                        column.group
                    } else {
                        column.col
                    }
                };
                let mut c = span.start;
                while c < span.end {
                    let Some(id) = source(c) else {
                        c += 1;
                        continue;
                    };
                    let end = (c..span.end)
                        .find(|&k| source(k) != Some(id))
                        .unwrap_or(span.end);
                    let color = self.style(id).background_color;
                    if color[3] > 0 {
                        let lo = (c..end).map(|k| ranges[k].0).fold(f64::INFINITY, f64::min);
                        let hi = (c..end)
                            .map(|k| ranges[k].1)
                            .fold(f64::NEG_INFINITY, f64::max);
                        let clip = if vertical {
                            let top = lo.max(rect.y);
                            let bottom = hi.min(rect.y + rect.height);
                            Rect {
                                x: rect.x,
                                y: top,
                                width: rect.width,
                                height: bottom - top,
                            }
                        } else {
                            let left = lo.max(rect.x);
                            let right = hi.min(rect.x + rect.width);
                            Rect {
                                x: left,
                                y: rect.y,
                                width: right - left,
                                height: rect.height,
                            }
                        };
                        if clip.width > 0. && clip.height > 0. {
                            scene.background_item(clip, [[0.; 2]; 4], color, transformed);
                        }
                    }
                    c = end;
                }
            }
        }
    }

    /// 合并边框的整张网格。
    pub(super) fn paint_table_grid(&self, table: NodeId, scene: &mut Scene) {
        let style = self.style(table);
        let grid = self.table_grid(table);
        let rows = grid.rows.len();
        let columns = grid.column_count();
        if rows == 0 || columns == 0 {
            return;
        }
        let borders: Collapsed = self.collapse_borders(table, &grid);
        let vertical = style.writing_mode.is_vertical();
        let rtl = style.direction == Direction::Rtl;
        let map = Mapping {
            vertical,
            inline_reversed: rtl,
            block_reversed: style.writing_mode == WritingMode::VerticalRl,
            columns,
            rows,
        };

        // 逻辑线的物理坐标：块轴线取自行盒，行内轴线取自起止于该线的单元格。
        let mut block_pos = vec![None; rows + 1];
        for (r, row) in grid.rows.iter().enumerate() {
            let Some(rect) = self.box_rects.get(&row.id) else {
                continue;
            };
            let (start, end) = match style.writing_mode {
                WritingMode::HorizontalTb => (rect.y, rect.y + rect.height),
                WritingMode::VerticalRl => (rect.x + rect.width, rect.x),
                WritingMode::VerticalLr => (rect.x, rect.x + rect.width),
            };
            block_pos[r].get_or_insert(start);
            block_pos[r + 1] = Some(end);
        }
        let mut inline_pos = vec![None; columns + 1];
        for cell in &grid.cells {
            let Some(rect) = self.box_rects.get(&cell.id) else {
                continue;
            };
            let (lo, hi) = if vertical {
                (rect.y, rect.y + rect.height)
            } else {
                (rect.x, rect.x + rect.width)
            };
            let (start, end) = if rtl { (hi, lo) } else { (lo, hi) };
            inline_pos[cell.column].get_or_insert(start);
            inline_pos[cell.column + cell.span].get_or_insert(end);
        }
        let fill = |v: Vec<Option<f64>>| -> Vec<f64> {
            let first = v.iter().flatten().copied().next().unwrap_or(0.);
            let mut last = first;
            v.into_iter()
                .map(|p| {
                    if let Some(p) = p {
                        last = p;
                    }
                    last
                })
                .collect()
        };
        let block_pos = fill(block_pos);
        let inline_pos = fill(inline_pos);
        // 物理线号按坐标递增排列。
        let physical = |positions: &[f64], reversed: bool| -> Vec<i64> {
            let mut out: Vec<i64> = positions.iter().map(|&p| unit(p)).collect();
            if reversed {
                out.reverse();
            }
            out
        };
        let inline_units = physical(&inline_pos, map.inline_reversed);
        let block_units = physical(&block_pos, map.block_reversed);
        let (xs, ys) = if vertical {
            (block_units, inline_units)
        } else {
            (inline_units, block_units)
        };

        let mut edges = Edges::default();
        let convert = |e: super::table_borders::Edge| Edge {
            width: e.used_width(),
            order: e.order,
            color: e.color,
        };
        for r in 0..=rows {
            for c in 0..columns {
                if let Some(e) = borders.block_line(r, c) {
                    let key = map.block_segment(r, c);
                    edges.add(key, convert(e));
                }
            }
        }
        for c in 0..=columns {
            for r in 0..rows {
                if let Some(e) = borders.inline_line(c, r) {
                    let key = map.inline_segment(c, r);
                    edges.add(key, convert(e));
                }
            }
        }
        // 长度为 0 的段（可合并列）不绘制。
        edges.lines.retain(|&(y, x, h), _| {
            if h {
                xs[x + 1] != xs[x]
            } else {
                ys[y + 1] != ys[y]
            }
        });
        let mut group_ends = BTreeSet::new();
        if !vertical {
            for group in &grid.groups {
                if group.end > group.start {
                    group_ends.insert(unit(block_pos[group.end]));
                }
            }
        }
        edges.paint(&xs, &ys, &group_ends, scene);
    }
}
