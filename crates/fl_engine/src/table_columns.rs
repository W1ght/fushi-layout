//! `<col>` / `<colgroup>` 的矩形（Blink `LayoutTableColumn::QuadsInAncestorInternal` /
//! `ForAllSynthesizedFragments`，refs/branch-heads/8127）。
//!
//! LayoutNG 的列与列组没有布局片段，但 `getBoundingClientRect()` 返回由表格合成的矩形：
//! - 行内方向取列几何（`ColumnGeometriesBuilder`）：起点为首列位置，尺寸到末列终点，
//!   列位置相对表格边框盒为「行内起点边框 + 内边距 + 一份 border-spacing + 列偏移」；
//! - 块轴方向取表格中全部行组片段的并集（不含首尾 border-spacing）；没有行组时块尺寸为 0，
//!   块起点在表格片段的块起点；
//! - 行内尺寸为 0 的列（折叠列、可合并列）：列几何矩形为空，`LogicalRect::Unite` 跳过空矩形，
//!   所以不并入行组的块轴范围，矩形是行内位置处的空矩形，块轴位于容器的块起点——有父列组时
//!   是列组的块起点（列相对列组定位），否则是表格片段的块起点（含标题）；
//! - 被网格裁掉的列（`<col span>` 超出列数、末尾的可合并列）没有几何，矩形是空的，位于
//!   父列组（若有几何）或表格边框盒的原点。
//!
//! 这些矩形只写入 `box_rects` 供导出与对照，不参与绘制（列背景由 table_paint.rs 按单元格裁出）。

use super::table_layout::Plan;
use super::{LayoutContext, NodeId, Rect};

impl LayoutContext<'_> {
    /// `offsets` 是 [`Plan::column_offsets`] 的结果；`origin` 是表格边框盒的物理左上角；
    /// `place(行内起点, 行内尺寸)` 把列的行内区间换成物理矩形（块轴取行组并集）；
    /// `collapse(矩形, 父列组矩形)` 把行内尺寸为 0 的列矩形换成容器块起点处的空矩形
    /// （没有父列组时容器是表格片段）。
    pub(super) fn place_table_columns(
        &mut self,
        plan: &Plan,
        offsets: &[(f64, f64)],
        origin: (f64, f64),
        place: &dyn Fn(f64, f64) -> Rect,
        collapse: &dyn Fn(Rect, Option<Rect>) -> Rect,
    ) {
        let live = offsets.len();
        let empty_at = |x: f64, y: f64| Rect {
            x,
            y,
            width: 0.,
            height: 0.,
        };
        let geometry = |start: usize, end: usize| -> Option<(Rect, bool)> {
            // 只有起始列在网格内时才有几何；跨出网格的部分被裁掉。
            if start >= live {
                return None;
            }
            let last = end.min(live).max(start + 1) - 1;
            let begin = offsets[start].0;
            Some((
                place(begin, offsets[last].1 - begin),
                offsets[last].1 - begin <= 0.,
            ))
        };
        // 列组：覆盖的列区间。
        let mut group_rects: Vec<(NodeId, Option<Rect>)> = Vec::new();
        for &(group, start, end) in &plan.grid.column_groups {
            let rect = if end > start {
                geometry(start, end).map(|(r, empty)| if empty { collapse(r, None) } else { r })
            } else {
                None
            };
            group_rects.push((group, rect));
            self.box_rects
                .insert(group, rect.unwrap_or(empty_at(origin.0, origin.1)));
        }
        // 列：同一个 `<col>` 占据连续的若干列（span）。
        let columns = &plan.all_columns;
        let mut i = 0;
        while i < columns.len() {
            let Some(col) = columns[i].col else {
                i += 1;
                continue;
            };
            let mut end = i + 1;
            while end < columns.len() && columns[end].col == Some(col) {
                end += 1;
            }
            let parent = columns[i]
                .group
                .and_then(|g| group_rects.iter().find(|(id, _)| *id == g))
                .and_then(|(_, r)| *r);
            let rect = match geometry(i, end) {
                Some((r, true)) => collapse(r, parent),
                Some((r, false)) => r,
                None => match parent {
                    Some(p) => empty_at(p.x, p.y),
                    None => empty_at(origin.0, origin.1),
                },
            };
            self.box_rects.insert(col, rect);
            i = end;
        }
    }
}
