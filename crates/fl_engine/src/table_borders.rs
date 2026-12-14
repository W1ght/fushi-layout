//! 合并边框模型的冲突解决（CSS 2.2 §17.6.2.1，Blink `TableBorders::ComputeTableBorders`）。
//!
//! 网格线按逻辑方向编号：块轴线 `r`（0..=行数）上每列一段，行内轴线 `c`（0..=列数）上
//! 每行一段。每段从相邻单元格、行、行组、列、列组与表格自身的对应边里选出胜者：
//! 1. `hidden` 压过一切，该段不绘制；
//! 2. `none` 最弱；
//! 3. 宽者胜；
//! 4. 等宽时按线型 double > solid > dashed > dotted > ridge > outset > groove > inset；
//! 5. 线型也相同时按来源 单元格 > 行 > 行组 > 列 > 列组 > 表格；
//! 6. 仍相同则保留先登记的一方，即逻辑上更靠行内起点、块起点的一方。

use super::table_grid::TableGrid;
use super::{LayoutContext, NodeId};
use crate::style::{BorderKind, ComputedStyle, Direction, WritingMode};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Edge {
    pub width: f64,
    pub kind: BorderKind,
    pub color: [u8; 4],
    /// 来源优先级：单元格 6、行 5、行组 4、列 3、列组 2、表格 1。
    pub source: u8,
    /// 登记顺序，供交点归属在等宽时比较。
    pub order: usize,
}

impl Edge {
    /// 本边是否压过已登记的 `old`。
    fn beats(&self, old: &Edge) -> bool {
        if old.kind == BorderKind::Hidden {
            return false;
        }
        if self.kind == BorderKind::Hidden {
            return true;
        }
        if self.kind == BorderKind::None || self.width <= 0. {
            return false;
        }
        if old.kind == BorderKind::None || old.width <= 0. {
            return true;
        }
        if self.width != old.width {
            return self.width > old.width;
        }
        if self.kind != old.kind {
            return self.kind > old.kind;
        }
        self.source > old.source
    }

    /// 实际绘制宽度：hidden 与 none 都不占宽度。
    pub fn used_width(&self) -> f64 {
        match self.kind {
            BorderKind::Hidden | BorderKind::None => 0.,
            _ => self.width,
        }
    }
}

/// 逻辑边序：块起点、行内终点、块终点、行内起点。
pub(super) const BLOCK_START: usize = 0;
pub(super) const INLINE_END: usize = 1;
pub(super) const BLOCK_END: usize = 2;
pub(super) const INLINE_START: usize = 3;

/// 逻辑边对应的物理边（上 0、右 1、下 2、左 3）。
pub(super) fn physical_side(wm: WritingMode, dir: Direction, logical: usize) -> usize {
    let rtl = dir == Direction::Rtl;
    let table: [usize; 4] = match wm {
        WritingMode::HorizontalTb => {
            if rtl {
                [0, 3, 2, 1]
            } else {
                [0, 1, 2, 3]
            }
        }
        WritingMode::VerticalRl => {
            if rtl {
                [1, 0, 3, 2]
            } else {
                [1, 2, 3, 0]
            }
        }
        WritingMode::VerticalLr => {
            if rtl {
                [3, 0, 1, 2]
            } else {
                [3, 2, 1, 0]
            }
        }
    };
    table[logical]
}

/// 解析后的整张网格。
pub(super) struct Collapsed {
    pub rows: usize,
    pub columns: usize,
    /// 块轴线，下标 `r * columns + c`。
    block_lines: Vec<Option<Edge>>,
    /// 行内轴线，下标 `c * rows + r`。
    inline_lines: Vec<Option<Edge>>,
}

impl Collapsed {
    pub fn block_line(&self, r: usize, c: usize) -> Option<Edge> {
        self.block_lines[r * self.columns + c]
    }

    pub fn inline_line(&self, c: usize, r: usize) -> Option<Edge> {
        self.inline_lines[c * self.rows + r]
    }

    fn put(slot: &mut Option<Edge>, edge: Edge) {
        match slot {
            Some(old) if !edge.beats(old) => {}
            _ => *slot = Some(edge),
        }
    }

    fn add_block(&mut self, r: usize, cols: std::ops::Range<usize>, edge: Edge) {
        for c in cols {
            let i = r * self.columns + c;
            Self::put(&mut self.block_lines[i], edge);
        }
    }

    fn add_inline(&mut self, c: usize, rows: std::ops::Range<usize>, edge: Edge) {
        for r in rows {
            let i = c * self.rows + r;
            Self::put(&mut self.inline_lines[i], edge);
        }
    }

    fn width(edge: Option<Edge>) -> f64 {
        edge.map_or(0., |e| e.used_width())
    }

    /// 单元格各逻辑边占用的一半边宽（沿边取最宽的一段）。
    pub fn cell_half(&self, row: usize, column: usize, rows: usize, span: usize) -> [f64; 4] {
        let along_block = |r: usize| {
            (column..column + span)
                .map(|c| Self::width(self.block_line(r, c)))
                .fold(0., f64::max)
        };
        let along_inline = |c: usize| {
            (row..row + rows)
                .map(|r| Self::width(self.inline_line(c, r)))
                .fold(0., f64::max)
        };
        // Blink `GetCellBorders`：边宽先取 `LayoutUnit(width)`，再按 LayoutUnit 整除 2
        // （奇数个 1/64 px 时向零截断，两半之和比原宽少 1/64 px）。
        let half = |w: f64| super::table_algo::px(super::table_algo::lu(w) / 2);
        [
            half(along_block(row)),
            half(along_inline(column + span)),
            half(along_block(row + rows)),
            half(along_inline(column)),
        ]
    }

    /// 表格外缘的一半边宽（逻辑序），用作合并模型下表格自身的边框（`UpdateTableBorder`：
    /// 对整张网格调用 `GetCellBorders(0, 0, 行数, 列数)`，每条外缘取沿边最宽的一段再整除 2）。
    pub fn table_half(&self) -> [f64; 4] {
        if self.rows == 0 || self.columns == 0 {
            return [0.; 4];
        }
        self.cell_half(0, 0, self.rows, self.columns)
    }
}

impl LayoutContext<'_> {
    /// 某元素一条逻辑边的边框，按表格的书写模式映射物理边。
    fn collapsed_edge(
        &self,
        style: &ComputedStyle,
        logical: usize,
        wm: WritingMode,
        dir: Direction,
        source: u8,
        order: usize,
    ) -> Edge {
        let side = physical_side(wm, dir, logical);
        let width = style.border_width[side];
        // 逻辑属性等没有记下线型的可见边框按实线参与比较。
        let kind = match style.table.border_kind[side] {
            BorderKind::None if width > 0. => BorderKind::Solid,
            kind => kind,
        };
        Edge {
            width,
            kind,
            color: style.border_flat_colors()[side],
            source,
            order,
        }
    }

    pub(super) fn collapse_borders(&self, table: NodeId, grid: &TableGrid) -> Collapsed {
        let table_style = self.style(table);
        let (wm, dir) = (table_style.writing_mode, table_style.direction);
        let rows = grid.rows.len();
        let columns = grid.column_count();
        let mut out = Collapsed {
            rows,
            columns,
            block_lines: vec![None; (rows + 1) * columns],
            inline_lines: vec![None; (columns + 1) * rows],
        };
        if rows == 0 || columns == 0 {
            return out;
        }
        let mut order = 0;
        let mut edge = |ctx: &Self, style: &ComputedStyle, side: usize, source: u8| {
            order += 1;
            ctx.collapsed_edge(style, side, wm, dir, source, order)
        };
        // 单元格按行序、列序登记，等优先级时先登记者（靠起点的一方）胜出。
        for cell in &grid.cells {
            let s = self.style(cell.id);
            let cols = cell.column..cell.column + cell.span;
            let span_rows = cell.row..cell.row + cell.rows;
            let e = edge(self, s, BLOCK_START, 6);
            out.add_block(cell.row, cols.clone(), e);
            let e = edge(self, s, BLOCK_END, 6);
            out.add_block(cell.row + cell.rows, cols, e);
            let e = edge(self, s, INLINE_START, 6);
            out.add_inline(cell.column, span_rows.clone(), e);
            let e = edge(self, s, INLINE_END, 6);
            out.add_inline(cell.column + cell.span, span_rows, e);
        }
        for (r, row) in grid.rows.iter().enumerate() {
            let s = self.style(row.id);
            let e = edge(self, s, BLOCK_START, 5);
            out.add_block(r, 0..columns, e);
            let e = edge(self, s, BLOCK_END, 5);
            out.add_block(r + 1, 0..columns, e);
            let e = edge(self, s, INLINE_START, 5);
            out.add_inline(0, r..r + 1, e);
            let e = edge(self, s, INLINE_END, 5);
            out.add_inline(columns, r..r + 1, e);
        }
        for group in &grid.groups {
            if group.start == group.end {
                continue;
            }
            let s = self.style(group.id);
            let e = edge(self, s, BLOCK_START, 4);
            out.add_block(group.start, 0..columns, e);
            let e = edge(self, s, BLOCK_END, 4);
            out.add_block(group.end, 0..columns, e);
            let e = edge(self, s, INLINE_START, 4);
            out.add_inline(0, group.start..group.end, e);
            let e = edge(self, s, INLINE_END, 4);
            out.add_inline(columns, group.start..group.end, e);
        }
        // 同一 `<col span>` 只登记一次，覆盖它的全部列。
        let mut c = 0;
        while c < columns {
            let Some(col) = grid.columns[c].col else {
                c += 1;
                continue;
            };
            let end = (c..columns)
                .find(|&k| grid.columns[k].col != Some(col))
                .unwrap_or(columns);
            let s = self.style(col);
            let e = edge(self, s, INLINE_START, 3);
            out.add_inline(c, 0..rows, e);
            let e = edge(self, s, INLINE_END, 3);
            out.add_inline(end, 0..rows, e);
            let e = edge(self, s, BLOCK_START, 3);
            out.add_block(0, c..end, e);
            let e = edge(self, s, BLOCK_END, 3);
            out.add_block(rows, c..end, e);
            c = end;
        }
        for &(group, start, end) in &grid.column_groups {
            let end = end.min(columns);
            if start >= end {
                continue;
            }
            let s = self.style(group);
            let e = edge(self, s, INLINE_START, 2);
            out.add_inline(start, 0..rows, e);
            let e = edge(self, s, INLINE_END, 2);
            out.add_inline(end, 0..rows, e);
            let e = edge(self, s, BLOCK_START, 2);
            out.add_block(0, start..end, e);
            let e = edge(self, s, BLOCK_END, 2);
            out.add_block(rows, start..end, e);
        }
        let s = self.style(table);
        let e = edge(self, s, BLOCK_START, 1);
        out.add_block(0, 0..columns, e);
        let e = edge(self, s, BLOCK_END, 1);
        out.add_block(rows, 0..columns, e);
        let e = edge(self, s, INLINE_START, 1);
        out.add_inline(0, 0..rows, e);
        let e = edge(self, s, INLINE_END, 1);
        out.add_inline(columns, 0..rows, e);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(width: f64, kind: BorderKind, source: u8) -> Edge {
        Edge {
            width,
            kind,
            color: [0; 4],
            source,
            order: 0,
        }
    }

    #[test]
    fn precedence_follows_css2() {
        let solid = e(1., BorderKind::Solid, 6);
        assert!(e(0., BorderKind::Hidden, 1).beats(&solid));
        assert!(!e(5., BorderKind::Double, 6).beats(&e(0., BorderKind::Hidden, 1)));
        assert!(e(2., BorderKind::Dotted, 1).beats(&solid));
        assert!(e(1., BorderKind::Double, 1).beats(&solid));
        assert!(e(1., BorderKind::Solid, 6).beats(&e(1., BorderKind::Solid, 5)));
        assert!(!e(1., BorderKind::Solid, 6).beats(&solid));
        assert!(!e(3., BorderKind::None, 6).beats(&solid));
    }

    #[test]
    fn vertical_rl_maps_block_start_to_right() {
        assert_eq!(
            physical_side(WritingMode::VerticalRl, Direction::Ltr, BLOCK_START),
            1
        );
        assert_eq!(
            physical_side(WritingMode::VerticalRl, Direction::Ltr, INLINE_START),
            0
        );
        assert_eq!(
            physical_side(WritingMode::HorizontalTb, Direction::Rtl, INLINE_START),
            1
        );
    }
}
