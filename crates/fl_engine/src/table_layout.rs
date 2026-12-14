//! CSS 表格布局（CSS 2.2 §17、CSS Tables 3，对照 Blink LayoutNG `TableLayoutAlgorithm`）。
//!
//! 流程与 Blink 相同：
//! 1. [`LayoutContext::table_grid`] 整理网格；合并边框时先解决冲突（table_borders.rs）。
//! 2. [`LayoutContext::table_plan`] 求单元格与 `<col>` 的列约束，按跨列数从小到大分配
//!    跨列单元格，得到网格的 min / max 行内尺寸（auto 与 fixed 两种算法）。
//! 3. 确定表格行内尺寸，把可分配宽度分给各列。
//! 4. 按列宽排单元格，求行高（基线对齐、跨行分配、表格高度多余量分配），最后按
//!    `vertical-align` 放置单元格内容。
//!
//! 本文件是横排实现；竖排表格复用第 1–3 步与行高算法，见 table_vertical.rs。

use super::table_algo::{
    distribute_auto, distribute_colspan, distribute_fixed, distribute_rows, grid_min_max, lu,
    lu_ceil, px, Constraint, Lu, RowSize,
};
use super::table_borders::{
    physical_side, Collapsed, BLOCK_END, BLOCK_START, INLINE_END, INLINE_START,
};
use super::table_grid::{GridCell, TableGrid};
use super::{snap_layout_unit, BlockResult, Direction, LayoutContext, MarginStrut, NodeId, Rect};
use crate::style::{
    BoxSizing, CellAlign, ComputedStyle, LengthOrAuto, MaxSize, MinSize, TableRole as Role,
    WritingMode,
};

/// 表格的列方案：网格、边框、列约束与 min / max 行内尺寸。横排、竖排共用。
pub(super) struct Plan {
    pub grid: TableGrid,
    pub borders: Option<Collapsed>,
    pub columns: Vec<Constraint>,
    /// 表格自身的逻辑边（块起点、行内终点、块终点、行内起点）：分离模型为边框加内边距，
    /// 合并模型为外缘半宽（内边距不生效）。
    pub edges: [f64; 4],
    /// 逻辑方向的间距：行内、块轴。合并模型为 0。
    pub spacing: [f64; 2],
    pub fixed: bool,
    /// 含表格边与间距的网格 min / max 行内尺寸（border-box）。
    pub min: f64,
    pub max: f64,
    pub writing_mode: WritingMode,
    pub direction: Direction,
}

impl Plan {
    /// 参与分配的（不可合并的）列数。
    pub fn live_columns(&self) -> usize {
        self.grid.mergeable.iter().filter(|m| !**m).count()
    }

    /// 列间距总量（含首尾两侧），没有列时为 0。
    pub fn inline_gutters(&self) -> f64 {
        let live = self.live_columns();
        if live == 0 {
            0.
        } else {
            self.spacing[0] * (live + 1) as f64
        }
    }

    /// 单元格的逻辑边框宽度：合并模型取解决冲突后的半宽，分离模型取自身边框。
    pub fn cell_border(&self, cell: &GridCell, style: &ComputedStyle) -> [f64; 4] {
        match &self.borders {
            Some(b) => b.cell_half(cell.row, cell.column, cell.rows, cell.span),
            None => std::array::from_fn(|l| {
                style.border_width[physical_side(self.writing_mode, self.direction, l)]
            }),
        }
    }

    /// 某个逻辑边对应的物理边。
    pub fn side(&self, logical: usize) -> usize {
        physical_side(self.writing_mode, self.direction, logical)
    }

    /// 把逻辑四边换成物理四边（上、右、下、左）。
    pub fn to_physical(&self, logical: [f64; 4]) -> [f64; 4] {
        let mut out = [0.; 4];
        for (l, v) in logical.into_iter().enumerate() {
            out[self.side(l)] = v;
        }
        out
    }

    /// 列宽分配后各列的行内起止偏移（相对表格边框盒的行内起点）。
    /// 可合并列宽度为 0，也不占间距。
    pub fn column_offsets(&self, widths: &[f64]) -> Vec<(f64, f64)> {
        let mut cursor = self.edges[INLINE_START] + self.spacing[0];
        let mut last_end = cursor;
        widths
            .iter()
            .zip(&self.grid.mergeable)
            .map(|(&w, &skip)| {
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

    /// 单元格的行内起点与尺寸。
    pub fn cell_extent(&self, offsets: &[(f64, f64)], cell: &GridCell) -> (f64, f64) {
        let start = offsets[cell.column].0;
        let end = offsets[cell.column..cell.column + cell.span]
            .iter()
            .map(|o| o.1)
            .fold(start, f64::max);
        (start, end - start)
    }

    /// 可分配给列的行内尺寸，按 auto / fixed 算法分给各列。
    pub fn column_widths(&self, inline_size: f64) -> Vec<f64> {
        let assignable = lu(inline_size
            - self.edges[INLINE_START]
            - self.edges[INLINE_END]
            - self.inline_gutters())
        .max(0);
        let sizes = if self.fixed {
            distribute_fixed(assignable, &self.columns, &self.grid.mergeable)
        } else {
            distribute_auto(assignable, &self.columns, &self.grid.mergeable, false)
        };
        sizes.into_iter().map(px).collect()
    }
}

/// 单元格测量结果（逻辑方向），用于求行高与内容对齐。
#[derive(Clone, Copy, Debug)]
pub(super) struct MeasuredCell {
    pub cell: GridCell,
    pub inline_start: f64,
    pub inline_size: f64,
    /// 按解决后的边框换算的单元格自然块尺寸。
    pub block_size: f64,
    /// 首行基线，相对单元格边框盒块起点；无内容的单元格不参与基线对齐。
    pub baseline: Option<f64>,
    pub align: CellAlign,
    /// 指定了确定的块尺寸。
    pub constrained: bool,
}

/// 行高求解结果。
pub(super) struct RowPlan {
    pub sizes: Vec<f64>,
    pub baselines: Vec<Option<f64>>,
    /// 行或其单元格指定了确定块尺寸。
    pub constrained: Vec<bool>,
}

impl RowPlan {
    /// 各行块起点（相对第一行块起点）。
    pub fn offsets(&self, spacing: f64) -> Vec<f64> {
        let mut out = vec![0.];
        for &s in &self.sizes {
            out.push(out.last().copied().unwrap_or(0.) + s + spacing);
        }
        out
    }

    /// 单元格跨越的块尺寸。
    pub fn cell_block(&self, offsets: &[f64], cell: &GridCell, spacing: f64) -> f64 {
        offsets[cell.row + cell.rows] - offsets[cell.row] - spacing
    }

    /// 单元格内容在块轴的偏移（CSS 2.2 §17.5.3）。
    pub fn align_shift(&self, m: &MeasuredCell, cell_block: f64) -> f64 {
        let free = (cell_block - m.block_size).max(0.);
        match m.align {
            CellAlign::Top => 0.,
            // Blink：可用空间的一半，LayoutUnit 整除。
            CellAlign::Middle => px(lu(free) / 2),
            CellAlign::Bottom => free,
            CellAlign::Baseline => match (self.baselines[m.cell.row], m.baseline) {
                (Some(row), Some(own)) => (row - own).clamp(0., free),
                _ => 0.,
            },
        }
    }
}

/// 是否有可见内容：空单元格不参与基线对齐，`empty-cells: hide` 时也不绘制背景与边框。
pub(super) fn has_content(ctx: &LayoutContext<'_>, id: NodeId) -> bool {
    use crate::dom::NodeKind;
    ctx.dom
        .node(id)
        .children
        .iter()
        .any(|&c| match &ctx.dom.node(c).kind {
            NodeKind::Text(t) => !t
                .chars()
                .all(|ch| matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{c}')),
            NodeKind::Element { .. } => ctx
                .styles
                .get(&c)
                .is_some_and(|s| s.display != super::Display::None),
            _ => false,
        })
}

/// 把作者长度换成单元格的边框盒尺寸。
fn border_box(v: f64, bp: f64, sizing: BoxSizing) -> f64 {
    match sizing {
        BoxSizing::ContentBox => v + bp,
        BoxSizing::BorderBox => v.max(bp),
    }
}

impl LayoutContext<'_> {
    /// 单元格（或 `<col>`）在行内方向的指定尺寸：(长度, 最小, 最大)，竖排取物理高度。
    fn inline_sizes(style: &ComputedStyle, vertical: bool) -> (LengthOrAuto, MinSize, MaxSize) {
        if vertical {
            (style.height, style.min_height, style.max_height)
        } else {
            (style.width, style.min_width, style.max_width)
        }
    }

    /// 单元格的行内约束（`ComputeCellInlineConstraint`）。尺寸含内边距与边框。
    fn cell_constraint(&mut self, plan: &Plan, cell: &GridCell, vertical: bool) -> Constraint {
        let cs = self.style(cell.id).clone();
        let border = plan.cell_border(cell, &cs);
        let pad_start = cs.padding[plan.side(INLINE_START)];
        let pad_end = cs.padding[plan.side(INLINE_END)];
        let bp = pad_start + pad_end + border[INLINE_START] + border[INLINE_END];
        let (length, min_len, max_len) = Self::inline_sizes(&cs, vertical);
        let mut percent = None;
        let css = match length {
            LengthOrAuto::Percent(p) => {
                percent = Some(p);
                None
            }
            other => self
                .resolve_length_raw(other, None)
                .map(|v| lu(border_box(v, bp, cs.box_sizing))),
        };
        let css_min = match min_len {
            MinSize::Px(v) => Some(lu(border_box(v, bp, cs.box_sizing))),
            _ => None,
        };
        let css_max = match max_len {
            MaxSize::Px(v) => Some(lu(border_box(v, bp, cs.box_sizing))),
            _ => None,
        };
        if plan.fixed {
            // 固定布局不看内容，只看指定宽度。
            return Constraint {
                min: 0,
                max: css.unwrap_or(0),
                percent,
                constrained: css.is_some(),
            };
        }
        let (mi, ma) = if vertical {
            self.vertical_intrinsic_heights(cell.id)
        } else {
            self.intrinsic_widths(cell.id)
        };
        let bp_lu = lu(bp);
        let min_content = lu_ceil(mi) + bp_lu;
        let max_content = lu_ceil(ma) + bp_lu;
        let min = min_content.max(css_min.unwrap_or(0));
        let mut max = css.unwrap_or(max_content);
        if let Some(limit) = css_max {
            max = max.min(limit);
        }
        Constraint {
            min,
            max: max.max(min),
            percent,
            constrained: css.is_some(),
        }
    }

    /// `<col>` / `<colgroup>` 的列约束（`TableTypes::CreateColumn`）：列组宽度作为其列的默认值。
    fn column_element_constraint(
        &self,
        plan: &Plan,
        column: usize,
        vertical: bool,
    ) -> Option<Constraint> {
        let source = plan.grid.columns[column];
        let pick = |id: NodeId| {
            let (length, _, _) = Self::inline_sizes(self.style(id), vertical);
            match length {
                LengthOrAuto::Auto => None,
                LengthOrAuto::Percent(p) => Some(Constraint {
                    percent: Some(p),
                    ..Constraint::default()
                }),
                other => self.resolve_length_raw(other, None).map(|v| Constraint {
                    min: 0,
                    max: lu(v.max(0.)),
                    percent: None,
                    constrained: true,
                }),
            }
        };
        source
            .col
            .and_then(pick)
            .or_else(|| source.group.and_then(pick))
    }

    /// 表格的列方案。`vertical` 为真时行内方向是物理竖直方向。
    pub(super) fn table_plan(&mut self, id: NodeId) -> Plan {
        let style = self.style(id).clone();
        let vertical = style.writing_mode.is_vertical();
        let grid = self.table_grid(id);
        let collapsed = style.table.collapse;
        let borders = collapsed.then(|| self.collapse_borders(id, &grid));
        let (wm, dir) = (style.writing_mode, style.direction);
        let physical = |l: usize| physical_side(wm, dir, l);
        let edges: [f64; 4] = match &borders {
            Some(b) => b.table_half(),
            None => std::array::from_fn(|l| {
                style.border_width[physical(l)] + style.padding[physical(l)]
            }),
        };
        let [sx, sy] = style.table.spacing;
        let spacing = if collapsed {
            [0.; 2]
        } else if vertical {
            [sy, sx]
        } else {
            [sx, sy]
        };
        let (table_length, _, _) = Self::inline_sizes(&style, vertical);
        let fixed = style.table.fixed && table_length != LengthOrAuto::Auto;
        let n = grid.column_count();
        let mut plan = Plan {
            grid,
            borders,
            columns: vec![Constraint::default(); n],
            edges,
            spacing,
            fixed,
            min: 0.,
            max: 0.,
            writing_mode: wm,
            direction: dir,
        };
        for c in 0..n {
            if let Some(constraint) = self.column_element_constraint(&plan, c, vertical) {
                plan.columns[c].encompass(constraint);
            }
        }
        // 固定布局只看第一行。
        let cells: Vec<GridCell> = plan
            .grid
            .cells
            .iter()
            .copied()
            .filter(|c| !fixed || c.row == 0)
            .collect();
        let mut spanning = Vec::new();
        for cell in &cells {
            let constraint = self.cell_constraint(&plan, cell, vertical);
            if cell.span == 1 {
                plan.columns[cell.column].encompass(constraint);
            } else {
                spanning.push((*cell, constraint));
            }
        }
        // 跨列单元格按跨度从小到大、再按起始列分配（Blink `DistributeColspanCellsToColumns`）。
        spanning.sort_by_key(|(c, _)| (c.span, c.column));
        let spacing_lu = lu(spacing[0]);
        for (cell, constraint) in spanning {
            let range = cell.column..cell.column + cell.span;
            if fixed {
                // 固定布局：跨列单元格的指定宽度平分给尚未指定宽度的列。
                let live = range
                    .clone()
                    .filter(|&c| !plan.grid.mergeable[c])
                    .count()
                    .max(1) as Lu;
                for c in range {
                    let col = &mut plan.columns[c];
                    if col.constrained || col.percent.is_some() || plan.grid.mergeable[c] {
                        continue;
                    }
                    if constraint.constrained {
                        col.max = ((constraint.max - spacing_lu * (live - 1)) / live).max(0);
                        col.constrained = true;
                    } else if let Some(p) = constraint.percent {
                        col.percent = Some(p / live as f64);
                    }
                }
                continue;
            }
            let skip = plan.grid.mergeable[range.clone()].to_vec();
            distribute_colspan(&mut plan.columns[range], &skip, constraint, spacing_lu);
        }
        let (min, max) = if fixed {
            let sum: Lu = plan
                .columns
                .iter()
                .zip(&plan.grid.mergeable)
                .filter(|(c, skip)| !**skip && c.constrained)
                .map(|(c, _)| c.max)
                .sum();
            (sum, sum)
        } else {
            grid_min_max(&plan.columns, &plan.grid.mergeable, false)
        };
        let outside = plan.edges[INLINE_START] + plan.edges[INLINE_END] + plan.inline_gutters();
        plan.min = px(min) + outside;
        plan.max = px(max) + outside;
        plan
    }

    /// 标题对表格最小行内尺寸的贡献。
    pub(super) fn caption_min(&mut self, plan: &Plan) -> f64 {
        let vertical = plan.writing_mode.is_vertical();
        let mut min: f64 = 0.;
        for &caption in &plan.grid.captions.clone() {
            let contribution = if vertical {
                self.vertical_outer_intrinsic_contribution(caption).0
            } else {
                self.outer_intrinsic_contribution(caption).0
            };
            min = min.max(contribution);
        }
        min
    }

    /// 表格的行内尺寸（`ComputeTableInlineSize`）：指定尺寸不小于网格最小尺寸；
    /// auto 时在 min 与 max 之间取可用空间。`overridden` 是父级指定的内容尺寸。
    pub(super) fn table_inline_size(
        &self,
        plan: &Plan,
        style: &ComputedStyle,
        available: f64,
        overridden: Option<f64>,
        caption_min: f64,
    ) -> f64 {
        let vertical = plan.writing_mode.is_vertical();
        let (length, _, _) = Self::inline_sizes(style, vertical);
        let edges = plan.edges[INLINE_START] + plan.edges[INLINE_END];
        let margins = if vertical {
            style.margin[0] + style.margin[2]
        } else {
            style.margin[1] + style.margin[3]
        };
        let min = plan.min.max(caption_min);
        let specified = overridden.map(|w| w + edges).or_else(|| {
            self.resolve_length_raw(length, Some(available))
                .map(|v| match style.box_sizing {
                    BoxSizing::BorderBox => v,
                    BoxSizing::ContentBox => v + edges,
                })
        });
        match specified {
            Some(v) => v.max(min),
            None => (available - margins).min(plan.max).max(min),
        }
    }

    /// 行高：行的指定高度、单行单元格、基线对齐，再按跨度从小到大分配跨行单元格
    /// （`ComputeSectionMinimumRowBlockSizes`、`DistributeRowspanCellToRows`）。
    pub(super) fn table_rows(
        &self,
        plan: &Plan,
        measured: &[MeasuredCell],
        vertical: bool,
    ) -> RowPlan {
        let mut rows: Vec<RowSize> = plan
            .grid
            .rows
            .iter()
            .map(|row| {
                let s = self.style(row.id);
                let length = if vertical { s.width } else { s.height };
                match length {
                    LengthOrAuto::Px(v) => RowSize {
                        size: lu(v.max(0.)),
                        constrained: true,
                    },
                    _ => RowSize::default(),
                }
            })
            .collect();
        let mut ascent: Vec<Option<Lu>> = vec![None; rows.len()];
        let mut descent: Vec<Lu> = vec![0; rows.len()];
        let mut spanning = Vec::new();
        for m in measured {
            let r = m.cell.row;
            let size = lu(m.block_size);
            if m.cell.rows > 1 {
                spanning.push((m.cell, size));
                continue;
            }
            rows[r].constrained |= m.constrained;
            match (m.align, m.baseline) {
                (CellAlign::Baseline, Some(b)) if !vertical => {
                    let b = lu(b);
                    ascent[r] = Some(ascent[r].map_or(b, |a| a.max(b)));
                    descent[r] = descent[r].max(size - b);
                }
                _ => rows[r].size = rows[r].size.max(size),
            }
        }
        for (r, row) in rows.iter_mut().enumerate() {
            if let Some(a) = ascent[r] {
                row.size = row.size.max(a + descent[r]);
            }
        }
        spanning.sort_by_key(|(c, _)| (c.rows, c.row));
        let spacing = lu(plan.spacing[1]);
        for (cell, size) in spanning {
            distribute_rows(&mut rows[cell.row..cell.row + cell.rows], size, spacing);
        }
        RowPlan {
            sizes: rows.iter().map(|r| px(r.size)).collect(),
            baselines: ascent.into_iter().map(|a| a.map(px)).collect(),
            constrained: rows.iter().map(|r| r.constrained).collect(),
        }
    }

    /// 表格指定块尺寸大于网格时，多余量分给表体行组里的行（没有表体时分给全部行）。
    pub(super) fn grow_table_rows(&self, plan: &Plan, rows: &mut RowPlan, content: f64) {
        if rows.sizes.is_empty() {
            return;
        }
        let bodies: Vec<NodeId> = plan
            .grid
            .groups
            .iter()
            .filter(|g| g.role == Role::Group)
            .map(|g| g.id)
            .collect();
        let body: Vec<usize> = (0..rows.sizes.len())
            .filter(|&i| plan.grid.rows[i].group.is_none_or(|g| bodies.contains(&g)))
            .collect();
        let set: Vec<usize> = if body.is_empty() {
            (0..rows.sizes.len()).collect()
        } else {
            body
        };
        let gutters = plan.spacing[1] * (rows.sizes.len() + 1) as f64;
        let used: f64 = rows.sizes.iter().sum::<f64>() + gutters;
        let extra = content - used;
        if extra <= 0. {
            return;
        }
        let mut subset: Vec<RowSize> = set
            .iter()
            .map(|&i| RowSize {
                size: lu(rows.sizes[i]),
                constrained: rows.constrained[i],
            })
            .collect();
        let desired = subset.iter().map(|r| r.size).sum::<Lu>() + lu(extra);
        distribute_rows(&mut subset, desired, 0);
        for (&i, r) in set.iter().zip(subset) {
            rows.sizes[i] = px(r.size);
        }
    }

    pub(super) fn table_intrinsic(&mut self, id: NodeId) -> (f64, f64) {
        let plan = self.table_plan(id);
        let caption = self.caption_min(&plan);
        let edges = plan.edges[INLINE_START] + plan.edges[INLINE_END];
        let min = plan.min.max(caption);
        (min - edges, plan.max.max(min) - edges)
    }

    pub(super) fn layout_table(
        &mut self,
        id: NodeId,
        ax: f64,
        ay: f64,
        available: f64,
        bfc: bool,
    ) -> BlockResult {
        let style = self.style(id).clone();
        let plan = self.table_plan(id);
        let caption_min = self.caption_min(&plan);
        let overridden = self.width_override.get(&id).copied();
        let width = self.table_inline_size(&plan, &style, available, overridden, caption_min);
        let widths = plan.column_widths(width);
        let offsets = plan.column_offsets(&widths);
        let rtl = style.direction == Direction::Rtl;
        let extra = (available - width - style.margin[1] - style.margin[3]).max(0.);
        let x = snap_layout_unit(
            ax + style.margin[3]
                + if style.margin_auto[3] {
                    if style.margin_auto[1] {
                        extra / 2.
                    } else {
                        extra
                    }
                } else {
                    0.
                },
        );
        // 逻辑行内偏移换成物理横坐标。
        let physical_x = |offset: f64, size: f64| {
            if rtl {
                x + width - offset - size
            } else {
                x + offset
            }
        };
        let top = snap_layout_unit(ay + if bfc { 0. } else { style.margin[0] });
        let mut y = top;
        for &c in &plan.grid.captions {
            if !self.style(c).table.caption_bottom {
                y += self.layout_block(c, x, y, width, true).border_height;
            }
        }
        let grid_top = y;
        let [gx, gy] = plan.spacing;
        let first_row =
            grid_top + plan.edges[BLOCK_START] + if plan.grid.rows.is_empty() { 0. } else { gy };

        // 第一遍：按列宽排每个单元格，全部放在第一行的位置，之后整体平移。
        let mut measured = Vec::with_capacity(plan.grid.cells.len());
        for cell in plan.grid.cells.clone() {
            let cs = self.style(cell.id).clone();
            let (start, w) = plan.cell_extent(&offsets, &cell);
            let res = plan.to_physical(plan.cell_border(&cell, &cs));
            let content = (w - cs.padding[1] - cs.padding[3] - res[1] - res[3]).max(0.);
            self.width_override.insert(cell.id, content);
            // layout_block 按单元格自身的边框放内容；平移盒的起点，使内容落在解决后的边框之内。
            let box_x = physical_x(start, w) + res[3] - cs.border_width[3] - cs.margin[3];
            let lift = res[0] - cs.border_width[0];
            let result = self.layout_block(cell.id, box_x, first_row + lift, w, true);
            self.width_override.remove(&cell.id);
            let block_size =
                result.border_height - cs.border_width[0] - cs.border_width[2] + res[0] + res[2];
            let baseline = if has_content(self, cell.id) {
                Some(
                    result
                        .first_baseline
                        .map_or(block_size - res[2] - cs.padding[2], |b| b + lift),
                )
            } else {
                None
            };
            measured.push(MeasuredCell {
                cell,
                inline_start: start,
                inline_size: w,
                block_size,
                baseline,
                align: cs.table.align,
                constrained: matches!(cs.height, LengthOrAuto::Px(_)),
            });
        }
        let mut rows = self.table_rows(&plan, &measured, false);

        // CSS Tables：使用高度不能低于网格自然高度。定位时的百分比已在
        // 包含块坐标系里解析到内容区；非定位表格按其包含块的确定高度解析。
        let block_edges = plan.edges[BLOCK_START] + plan.edges[BLOCK_END];
        let target = self.height_override.get(&id).copied().or_else(|| {
            self.resolve_length_raw(style.height, self.containing_block_definite_height(id))
                .map(|h| Self::to_content_size(h, block_edges, style.box_sizing))
        });
        if let Some(height) = target {
            self.grow_table_rows(&plan, &mut rows, height);
        }
        let row_offsets = rows.offsets(gy);

        // 第二遍：平移到所在行并按 vertical-align 放置内容。
        let mut first_cell_baseline = None;
        for m in &measured {
            let cell_block = rows.cell_block(&row_offsets, &m.cell, gy);
            let shift = rows.align_shift(m, cell_block);
            let dy = row_offsets[m.cell.row] + shift;
            if dy != 0. {
                self.shift_subtree_y(m.cell.id, dy);
            }
            let cell_y = first_row + row_offsets[m.cell.row];
            self.box_rects.insert(
                m.cell.id,
                Rect {
                    x: physical_x(m.inline_start, m.inline_size),
                    y: cell_y,
                    width: m.inline_size,
                    height: cell_block,
                },
            );
            if m.cell.row == 0 && first_cell_baseline.is_none() {
                first_cell_baseline = m.baseline.map(|b| cell_y - top + b + shift);
            }
        }
        let track_start = plan.edges[INLINE_START] + gx;
        let track = (width - plan.edges[INLINE_START] - plan.edges[INLINE_END] - 2. * gx).max(0.);
        let row_x = physical_x(track_start, track);
        let mut first = None;
        let mut last = None;
        for (i, row) in plan.grid.rows.iter().enumerate() {
            let row_y = first_row + row_offsets[i];
            self.box_rects.insert(
                row.id,
                Rect {
                    x: row_x,
                    y: row_y,
                    width: track,
                    height: rows.sizes[i],
                },
            );
            if let Some(b) = rows.baselines[i] {
                first.get_or_insert(row_y - top + b);
                last = Some(row_y - top + b);
            }
        }
        for group in &plan.grid.groups {
            if group.start == group.end {
                continue;
            }
            let start = first_row + row_offsets[group.start];
            let end = first_row + row_offsets[group.end] - gy;
            self.box_rects.insert(
                group.id,
                Rect {
                    x: row_x,
                    y: start,
                    width: track,
                    height: end - start,
                },
            );
        }
        let first = first.or(first_cell_baseline);
        let last = last.or(first);
        let grid_block = if plan.grid.rows.is_empty() {
            target.unwrap_or(0.)
        } else {
            row_offsets[rows.sizes.len()] + gy
        };
        y = grid_top + plan.edges[BLOCK_START] + grid_block + plan.edges[BLOCK_END];
        for &c in &plan.grid.captions {
            if self.style(c).table.caption_bottom {
                y += self.layout_block(c, x, y, width, true).border_height;
            }
        }
        self.box_rects.insert(
            id,
            Rect {
                x,
                y: top,
                width,
                height: y - top,
            },
        );
        BlockResult {
            border_height: y - top,
            margin_top: MarginStrut::from_margin(style.margin[0]),
            margin_bottom: MarginStrut::from_margin(style.margin[2]),
            collapsed_through: false,
            first_baseline: first,
            // 行内表格的基线是首行基线（CSS 2.2 §17.5.3）。
            last_baseline: if style.table.inline { first } else { last },
        }
    }
}
