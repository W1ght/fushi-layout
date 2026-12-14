//! 表格的 `visibility: collapse`（CSS 2.2 §17.5.5、CSS Tables 3 §5），照 Blink LayoutNG
//! （refs/branch-heads/8127）：
//!
//! 列与列组（`TableTypes::CreateColumn` 的 `is_collapsed`、`ComputeLocationsFromColumns`）
//! - `<col>` / `<colgroup>` 的计算值为 collapse 的列在列宽分配时照常参与；
//! - 跨列单元格保留的可分配列取区间内第一个未折叠的列，全折叠时取首列
//!   （`EnsureDistributableColumnExists`）；
//! - 求行高时单元格按折叠前的列宽测量；之后重算列位置（`shrink_collapsed`），折叠列宽 0、
//!   不占间距，单元格按新列宽排版，所跨列全部折叠的单元格不绘制（`is_hidden_due_to_layout`）；
//! - 表格的行内尺寸取折叠后的列总宽（`ComputeTableInlineSize` → `ComputeTableSizeFromColumns`，
//!   不小于标题最小尺寸）；父级指定了行内尺寸（`IsFixedInlineSize`）时保持不变。
//!
//! 行与行组（`ComputeMinimumRowBlockSize` 的 `is_collapsed`）
//! - 行或其所在行组为 collapse 时整行折叠；行高照常求解与分配，表格高度分配之后折叠行的
//!   高度清零，表格指定高度扣除该行高度（多于一行时再扣一份间距）（`ComputeRows`）；
//! - 行组内折叠行前不加间距（`TableSectionLayoutAlgorithm`）；行组之间照常加间距，
//!   空行组（没有行）不占间距；
//! - 单元格块尺寸只累计未折叠的行，起始行折叠的单元格块尺寸为 0（`ComputeCellBlockSize`）；
//! - 折叠的行整棵子树不绘制（`SetIsHiddenDueToLayout`）。

use super::table_borders::{INLINE_END, INLINE_START};
use super::table_grid::GridCell;
use super::table_layout::{table_sections, Plan, RowPlan};
use super::{LayoutContext, NodeId};
use crate::style::Visibility;

impl Plan {
    /// 是否有折叠的列。
    pub fn has_collapsed_columns(&self) -> bool {
        self.collapsed_columns.iter().any(|&c| c)
    }

    /// 折叠后的列位置（`ComputeLocationsFromColumns(shrink_collapsed = true)`）：可合并列与折叠列
    /// 宽 0、不占间距，位于前一列的终点。
    pub fn collapsed_column_offsets(&self, widths: &[f64]) -> Vec<(f64, f64)> {
        let mut cursor = self.content_edge(INLINE_START) + self.spacing[0];
        let mut last_end = cursor;
        widths
            .iter()
            .enumerate()
            .map(|(i, &w)| {
                let skip = self.grid.mergeable[i] || self.collapsed_columns[i];
                if skip {
                    (last_end, last_end)
                } else {
                    let span = (cursor, cursor + w);
                    last_end = span.1;
                    cursor += w + self.spacing[0];
                    span
                }
            })
            .collect()
    }

    /// 单元格所跨的列是否全部折叠（可合并的空列也算折叠位置）。
    pub fn cell_hidden_by_columns(&self, cell: &GridCell) -> bool {
        let end = (cell.column + cell.span).min(self.collapsed_columns.len());
        cell.column < end
            && (cell.column..end).all(|c| self.grid.mergeable[c] || self.collapsed_columns[c])
    }

    /// 折叠列后表格的行内尺寸（`ComputeTableSizeFromColumns`）：最后一列的终点加行内终点的
    /// 边与一份间距，不小于标题最小尺寸。Blink 这里用 `BorderPadding`（不含滚动条），
    /// 所以去掉列位置里行内起点一侧的滚动条。
    pub fn collapsed_inline_size(&self, offsets: &[(f64, f64)], caption_min: f64) -> f64 {
        match offsets.last() {
            Some(&(_, end)) => {
                (end - self.scrollbar[INLINE_START] + self.edges[INLINE_END] + self.spacing[0])
                    .max(caption_min)
            }
            None => caption_min,
        }
    }
}

impl RowPlan {
    /// 表格高度分配之后清零折叠行（`TableLayoutAlgorithm::ComputeRows` 末尾）。
    /// `target` 是表格指定的内容块尺寸，`block_edges` 是表格块轴两侧的边（换回边框盒判断是否为 0）。
    pub fn collapse_rows(&mut self, target: &mut Option<f64>, block_edges: f64, spacing: f64) {
        let count = self.sizes.len();
        for r in 0..count {
            if !self.collapsed[r] {
                continue;
            }
            if let Some(t) = target {
                if *t + block_edges != 0. {
                    *t -= self.sizes[r];
                    if count > 1 {
                        *t -= spacing;
                    }
                }
            }
            self.sizes[r] = 0.;
            self.rows[r].size = 0;
        }
    }
}

/// 行与行组在块轴的位置（`TableLayoutAlgorithm::GenerateFragment` 与
/// `TableSectionLayoutAlgorithm::Layout`），都相对第一行的块起点（即网格内容起点加一份间距；
/// 没有行时就是网格内容起点）。
pub(super) struct GridOffsets {
    /// 各行的块起点，末项为最后一个行组终点加一份间距。
    pub rows: Vec<f64>,
    /// 各行组（顺序同 [`table_sections`]）的（块起点, 块尺寸）。
    pub sections: Vec<(f64, f64)>,
}

/// 行组之间加间距；行组内第一个未折叠的行之后、未折叠的行之前加间距。没有折叠行时与
/// 「每行之后加一份间距」相同。
///
/// 没有行的行组（`HasDescendantsForTablePart` 为假）撤回它前面的间距，放在当前位置，
/// 块尺寸取表格高度分到它的量（`section_sizes`，`CreateSectionConstraintSpace` 对无行的
/// 行组给定固定块尺寸），之后的位置照样推进；最后一个行组之后仍加一份间距
/// （`border_spacing_after_last_section`）。
pub(super) fn row_offsets(
    plan: &Plan,
    sizes: &[f64],
    collapsed: &[bool],
    section_sizes: &[f64],
    spacing: f64,
) -> GridOffsets {
    let mut rows = vec![0.; sizes.len() + 1];
    let mut sections = Vec::new();
    // 按网格内容起点计；第一行的块起点前有一份间距。
    let base = if sizes.is_empty() { 0. } else { spacing };
    let mut pos = 0.;
    for (k, (start, count, _, _)) in table_sections(plan).into_iter().enumerate() {
        if count == 0 {
            let size = section_sizes.get(k).copied().unwrap_or(0.);
            sections.push((pos - base, size));
            pos += size;
            continue;
        }
        pos += spacing;
        let section_start = pos;
        let mut first_live = true;
        for r in start..start + count {
            if !first_live && !collapsed[r] {
                pos += spacing;
            }
            rows[r] = pos - base;
            pos += sizes[r];
            first_live &= collapsed[r];
        }
        sections.push((section_start - base, pos - section_start));
    }
    rows[sizes.len()] = pos + spacing - base;
    GridOffsets { rows, sections }
}

/// 单元格跨越的块尺寸（`ComputeCellBlockSize`）：起始行折叠时为 0，否则累计未折叠的行，
/// 首行以外的每一行再加一份间距。
pub(super) fn cell_block(sizes: &[f64], collapsed: &[bool], cell: &GridCell, spacing: f64) -> f64 {
    if collapsed[cell.row] {
        return 0.;
    }
    let mut size = 0.;
    for i in 0..cell.rows {
        let r = cell.row + i;
        if collapsed[r] {
            continue;
        }
        size += sizes[r];
        if i != 0 {
            size += spacing;
        }
    }
    size
}

impl LayoutContext<'_> {
    fn collapses(&self, id: NodeId) -> bool {
        self.styles
            .get(&id)
            .is_some_and(|s| s.visibility == Visibility::Collapse)
    }

    /// 网格各列是否折叠：取定义该列的 `<col>`（否则列组）的计算值；没有列元素的列不折叠。
    pub(super) fn collapsed_columns(&self, plan: &Plan) -> Vec<bool> {
        plan.all_columns
            .iter()
            .map(|c| c.col.or(c.group).is_some_and(|id| self.collapses(id)))
            .collect()
    }

    /// 各行是否折叠：行自身或其行组的计算值为 collapse。
    pub(super) fn collapsed_rows(&self, plan: &Plan) -> Vec<bool> {
        plan.grid
            .rows
            .iter()
            .map(|r| self.collapses(r.id) || r.group.is_some_and(|g| self.collapses(g)))
            .collect()
    }

    /// 折叠的行整棵子树不绘制；所跨列全部折叠的单元格同样不绘制。
    pub(super) fn hide_collapsed(&mut self, plan: &Plan, rows: &RowPlan, columns_collapsed: bool) {
        for (r, row) in plan.grid.rows.iter().enumerate() {
            if rows.collapsed[r] {
                self.hidden_by_layout.insert(row.id);
            }
        }
        if columns_collapsed {
            for cell in &plan.grid.cells {
                if plan.cell_hidden_by_columns(cell) {
                    self.hidden_by_layout.insert(cell.id);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(row: usize, rows: usize) -> GridCell {
        GridCell {
            id: 0,
            row,
            column: 0,
            span: 1,
            rows,
        }
    }

    /// 跨行单元格跳过折叠行，不为其累计间距。
    #[test]
    fn cell_block_skips_collapsed_rows() {
        let sizes = [10., 20., 30.];
        let collapsed = [false, true, false];
        assert_eq!(cell_block(&sizes, &collapsed, &cell(0, 3), 2.), 42.);
        assert_eq!(cell_block(&sizes, &collapsed, &cell(1, 2), 2.), 0.);
    }
}
